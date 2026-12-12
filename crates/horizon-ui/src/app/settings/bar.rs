use egui::{Align, Button, Color32, CornerRadius, Layout, Margin, RichText, Sense, Stroke, Vec2};

use super::{SettingsAction, SettingsStatus};
use crate::theme;

pub(super) fn render(
    ui: &mut egui::Ui,
    editor: &mut super::SettingsEditor,
    is_valid: bool,
    has_changes: bool,
) -> SettingsAction {
    let mut action = SettingsAction::None;

    egui::Panel::bottom(super::SETTINGS_BAR_ID)
        .exact_size(super::SETTINGS_BAR_HEIGHT)
        .frame(
            egui::Frame::default()
                .fill(theme::BG_ELEVATED())
                .inner_margin(Margin::symmetric(20, 8))
                .stroke(Stroke::new(1.0_f32, theme::BORDER_SUBTLE())),
        )
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            // Place footer buttons from the right edge first so the status line
            // truncates into the remaining width instead of colliding with them.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if editor.active_tab.on_home() {
                    editor.home.footer(ui, editor.active_tab, has_changes);
                    return;
                }
                let status = &editor.status;
                {
                    let save_enabled = has_changes && is_valid && !matches!(status, SettingsStatus::Saving);
                    let save_text = if editor.home.name().is_some() && ui.available_width() > 425. {
                        "Save on this device"
                    } else {
                        "Save"
                    };
                    let save_button = Button::new(RichText::new(save_text).size(13.0).color(theme::BG()).strong())
                        .fill(theme::ACCENT())
                        .stroke(Stroke::new(1.0, theme::ACCENT()))
                        .corner_radius(CornerRadius::same(8))
                        .min_size(Vec2::new(0.0, 32.0));
                    if ui.add_enabled(save_enabled, save_button).clicked() {
                        action = SettingsAction::Save;
                    }

                    // Revert keeps its slot while there are no unsaved edits so Save stays fixed.
                    let revert_button = Button::new(RichText::new("Revert").size(13.0).color(theme::FG()))
                        .fill(theme::PANEL_BG_ALT())
                        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
                        .corner_radius(CornerRadius::same(8))
                        .min_size(Vec2::new(0.0, 32.0));
                    if ui.add_visible(has_changes, revert_button).clicked() {
                        action = SettingsAction::Revert;
                    }
                }

                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let (dot_color, label, text_color, hover) = status_presentation(status, is_valid, has_changes);
                    let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter().circle_filled(dot_rect.center(), 4.0, dot_color);
                    let response =
                        ui.add(egui::Label::new(RichText::new(label).color(text_color).size(13.0)).truncate());
                    if let Some(detail) = hover {
                        response.on_hover_text(detail);
                    }
                });
            });
        });

    action
}

fn status_presentation(
    status: &SettingsStatus,
    is_valid: bool,
    has_changes: bool,
) -> (Color32, &'static str, Color32, Option<&str>) {
    if !is_valid {
        let detail = match status {
            SettingsStatus::Error(message) if !message.is_empty() => Some(message.as_str()),
            _ => Some("Invalid config"),
        };
        return (theme::PALETTE_RED(), "Invalid config", theme::PALETTE_RED(), detail);
    }
    if matches!(status, SettingsStatus::Saving) {
        return (theme::FG_SOFT(), "Saving", theme::FG_SOFT(), None);
    }
    if has_changes {
        return (
            theme::PALETTE_YELLOW(),
            "Unsaved changes, previewing live",
            theme::FG_SOFT(),
            None,
        );
    }
    (theme::PALETTE_GREEN(), "Saved", theme::FG_SOFT(), None)
}
