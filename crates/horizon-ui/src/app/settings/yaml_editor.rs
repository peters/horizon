use egui::{CornerRadius, FontId, Frame, Margin, RichText, Stroke, Ui, Vec2};

use super::widgets;
use crate::app::yaml_highlight::highlight_yaml;
use crate::theme;

/// Render the Advanced section: full-width Config file YAML editor card above the Reset card.
/// Returns `true` when the user clicks "Reset defaults".
pub(super) fn render(
    ui: &mut Ui,
    config_path: &str,
    buffer: &mut String,
    is_valid: bool,
    available_height: f32,
) -> bool {
    let mut reset_clicked = false;
    let content_width = ui.available_width().clamp(1.0, widgets::GRID_MAX_WIDTH);
    // Reserve space for the card heading, path line, note row, gap, and Reset card below.
    let editor_height = (available_height - 312.0).max(240.0);

    ui.allocate_ui_with_layout(
        Vec2::new(content_width, 0.0),
        egui::Layout::top_down(egui::Align::LEFT),
        |ui| {
            ui.set_width(content_width);

            let mut tag = |ui: &mut Ui| {
                let (label, color) = if is_valid {
                    ("Valid", theme::PALETTE_GREEN())
                } else {
                    ("Invalid", theme::PALETTE_RED())
                };
                widgets::status_tag(ui, label, color);
            };
            widgets::card(ui, "CONFIG FILE", Some(&mut tag), |ui, scope| {
                scope.body_row(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(config_path)
                                .color(theme::FG_SOFT())
                                .size(11.0)
                                .monospace(),
                        )
                        .truncate(),
                    );
                    ui.add_space(8.0);

                    let font_id = FontId::monospace(12.0);
                    let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _wrap_width: f32| {
                        let job = highlight_yaml(text.as_str(), &font_id);
                        ui.fonts_mut(|f| f.layout_job(job))
                    };

                    Frame::NONE
                        .fill(theme::BG())
                        .stroke(Stroke::new(1.0_f32, theme::BORDER_SUBTLE()))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            // Keep the editor inside the card's width and scroll horizontally so long
                            // lines never widen the Settings panel.
                            let width = (ui.available_width() - ui.spacing().scroll.bar_width).max(1.0);
                            egui::ScrollArea::both()
                                .id_salt("settings_advanced_yaml_scroll")
                                .min_scrolled_height(editor_height)
                                .max_height(editor_height)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::TextEdit::multiline(buffer)
                                            .font(font_id.clone())
                                            .desired_width(width)
                                            .desired_rows(24)
                                            .frame(Frame::NONE)
                                            .layouter(&mut layouter),
                                    );
                                });
                        });
                });

                scope.body_row(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "The same settings as text. Edits preview live and are saved to the settings store.",
                            )
                            .color(theme::FG_SOFT())
                            .size(12.0),
                        )
                        .wrap(),
                    );
                });
            });

            ui.add_space(widgets::GRID_GAP);

            widgets::card(ui, "RESET", None, |ui, scope| {
                scope.setting_row(
                    ui,
                    "Reset all settings to defaults",
                    "Every setting goes back to its built-in value, including presets, shortcuts, browser providers \
                     and the list of named secrets. Nothing is saved until you click Save.",
                    None,
                    140.0,
                    |ui| {
                        let button =
                            egui::Button::new(RichText::new("Reset defaults").size(13.0).color(theme::PALETTE_RED()))
                                .fill(theme::PANEL_BG_ALT())
                                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
                                .corner_radius(CornerRadius::same(8))
                                .min_size(Vec2::new(0.0, 32.0));
                        if ui.add(button).clicked() {
                            reset_clicked = true;
                        }
                    },
                );
            });
        },
    );

    reset_clicked
}
