use egui::{Align, Layout, RichText, Ui, Vec2};
use horizon_core::{Config, PanelKind, PanelResume, PresetConfig};

use super::widgets::{self, CardScope, TextWellOptions};
use crate::theme;

const PRESETS_MAX_WIDTH: f32 = 1100.0;
const INLINE_ROW_MIN_WIDTH: f32 = 660.0;

const ALL_KINDS: [PanelKind; 12] = [
    PanelKind::Shell,
    PanelKind::Ssh,
    PanelKind::Codex,
    PanelKind::Claude,
    PanelKind::OpenCode,
    PanelKind::Agy,
    PanelKind::KiloCode,
    PanelKind::Pi,
    PanelKind::Grok,
    PanelKind::Command,
    PanelKind::Browser,
    PanelKind::Device,
];

/// Render the Presets settings section as one full-width card (max 1100 pt).
/// Returns `true` when the preset list or any individual preset was modified.
pub(super) fn render(ui: &mut Ui, config: &mut Config) -> bool {
    let mut changed = false;
    let mut add_clicked = false;
    let content_width = ui.available_width().clamp(1.0, PRESETS_MAX_WIDTH);

    ui.allocate_ui_with_layout(Vec2::new(content_width, 0.0), Layout::top_down(Align::LEFT), |ui| {
        ui.set_width(content_width);

        let mut header_action = |ui: &mut Ui| {
            if widgets::secondary_button(ui, "New preset").clicked() {
                add_clicked = true;
            }
        };

        widgets::card(ui, "PANEL PRESETS", Some(&mut header_action), |ui, scope| {
            let mut remove_index: Option<usize> = None;
            for (index, preset) in config.presets.iter_mut().enumerate() {
                changed |= render_preset_row(ui, scope, index, preset, &mut remove_index);
            }
            if let Some(index) = remove_index {
                config.presets.remove(index);
                changed = true;
            }

            scope.note_row(ui, "Templates for quickly creating new panels via the command palette.");
        });
    });

    if add_clicked {
        config.presets.push(PresetConfig {
            name: "New Preset".to_string(),
            alias: None,
            kind: PanelKind::Shell,
            command: None,
            args: Vec::new(),
            resume: PanelResume::Fresh,
            ssh_connection: None,
        });
        changed = true;
    }

    changed
}

fn render_preset_row(
    ui: &mut Ui,
    scope: &mut CardScope,
    index: usize,
    preset: &mut PresetConfig,
    remove_index: &mut Option<usize>,
) -> bool {
    let mut changed = false;

    scope.body_row(ui, |ui| {
        let inner_width = ui.available_width().max(1.0);
        let name_empty = preset.name.trim().is_empty();

        if inner_width >= INLINE_ROW_MIN_WIDTH {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                changed |= render_name_field(ui, index, &mut preset.name, name_empty, 200.0);
                changed |= render_alias_field(ui, index, &mut preset.alias, 76.0);
                changed |= render_kind_with_cleanup(ui, index, preset);
                changed |= render_resume_combo(ui, index, &mut preset.resume);

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::danger_button(ui, "Delete").clicked() {
                        *remove_index = Some(index);
                    }
                });
            });
        } else {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let name_width = (inner_width - 88.0).clamp(120.0, 280.0);
                changed |= render_name_field(ui, index, &mut preset.name, name_empty, name_width);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::danger_button(ui, "Delete").clicked() {
                        *remove_index = Some(index);
                    }
                });
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(10.0, 6.0);
                changed |= render_alias_field(ui, index, &mut preset.alias, 84.0);
                changed |= render_kind_with_cleanup(ui, index, preset);
                changed |= render_resume_combo(ui, index, &mut preset.resume);
            });
        }

        if preset.kind == PanelKind::Device {
            ui.add_space(8.0);
            changed |= render_device_address(ui, index, preset);
        }

        render_preset_errors(ui, preset, name_empty);
    });

    changed
}

fn render_name_field(ui: &mut Ui, index: usize, name: &mut String, name_empty: bool, width: f32) -> bool {
    let id = ui.scope_id().with(("preset_name", index));
    let response = widgets::text_well(
        ui,
        id,
        name,
        TextWellOptions {
            hint: "Name",
            width,
            monospace: false,
            invalid: name_empty,
            char_limit: None,
        },
    );
    let changed = response.changed();
    if name_empty {
        response.on_hover_text("Preset name cannot be empty");
    }
    changed
}

fn render_alias_field(ui: &mut Ui, index: usize, alias: &mut Option<String>, width: f32) -> bool {
    let mut alias_str = alias.as_deref().unwrap_or_default().to_owned();
    let id = ui.scope_id().with(("preset_alias", index));
    let response = widgets::text_well(
        ui,
        id,
        &mut alias_str,
        TextWellOptions {
            hint: "alias",
            width,
            monospace: true,
            invalid: false,
            char_limit: None,
        },
    );
    if response.changed() {
        *alias = if alias_str.is_empty() { None } else { Some(alias_str) };
        true
    } else {
        false
    }
}

fn render_kind_with_cleanup(ui: &mut Ui, index: usize, preset: &mut PresetConfig) -> bool {
    let before = preset.kind;
    let changed = render_kind_combo(ui, index, &mut preset.kind);
    // A device address means nothing to another kind.
    if preset.kind != before
        && [before, preset.kind]
            .iter()
            .any(|kind| matches!(kind, PanelKind::Device))
    {
        preset.command = None;
    }
    changed
}

/// The VNC address of a Device preset, with its route when the preset
/// tunnels through SSH; the red message is tied to an invalid target only.
fn render_device_address(ui: &mut Ui, index: usize, preset: &mut PresetConfig) -> bool {
    let mut changed = false;
    let invalid = horizon_core::DeviceViewTarget::parse(preset.command.as_deref().unwrap_or_default()).is_err();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        ui.label(RichText::new("VNC address").size(12.0).color(theme::FG_SOFT()));
        let address = preset.command.get_or_insert_default();
        let field_width = ui.available_width().clamp(140.0, 260.0);
        let id = ui.scope_id().with(("preset_vnc_address", index));
        changed |= widgets::text_well(
            ui,
            id,
            address,
            TextWellOptions {
                hint: "127.0.0.1:5900",
                width: field_width,
                monospace: true,
                invalid,
                char_limit: None,
            },
        )
        .changed();
    });
    if let Some(connection) = preset.ssh_connection.as_ref() {
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                RichText::new(format!(
                    "Reached through ssh -W on {}; the address is as seen from that host.",
                    connection.display_label()
                ))
                .color(theme::FG_SOFT())
                .size(12.0),
            )
            .wrap(),
        );
    }
    changed
}

fn render_preset_errors(ui: &mut Ui, preset: &PresetConfig, name_empty: bool) {
    if name_empty {
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                RichText::new("Preset name cannot be empty")
                    .color(theme::PALETTE_RED())
                    .size(12.0),
            )
            .wrap(),
        );
    }

    if preset.kind == PanelKind::Device
        && horizon_core::DeviceViewTarget::parse(preset.command.as_deref().unwrap_or_default()).is_err()
    {
        ui.add_space(4.0);
        let message = if preset.ssh_connection.is_some() {
            "Enter the loopback IP and port as seen from the preset's SSH host."
        } else {
            "Enter a loopback IP and port for the local device."
        };
        ui.add(egui::Label::new(RichText::new(message).color(theme::PALETTE_RED()).size(12.0)).wrap());
    }

    if preset.kind == PanelKind::Ssh
        && let Some(ref conn) = preset.ssh_connection
        && !conn.is_valid()
    {
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                RichText::new("SSH host cannot be empty")
                    .color(theme::PALETTE_RED())
                    .size(12.0),
            )
            .wrap(),
        );
    }
}

fn render_kind_combo(ui: &mut Ui, index: usize, kind: &mut PanelKind) -> bool {
    let mut changed = false;
    ui.label(RichText::new("Kind").color(theme::FG_SOFT()).size(12.0));
    let kind_id = egui::Id::unique("preset_kind").with(index);
    egui::ComboBox::from_id_salt(kind_id)
        .selected_text(kind.display_name())
        .width(100.0)
        .show_ui(ui, |ui| {
            for k in ALL_KINDS {
                if ui.selectable_value(kind, k, k.display_name()).changed() {
                    changed = true;
                }
            }
        });
    changed
}

fn render_resume_combo(ui: &mut Ui, index: usize, resume: &mut PanelResume) -> bool {
    let mut changed = false;
    ui.label(RichText::new("Resume").color(theme::FG_SOFT()).size(12.0));
    let resume_id = egui::Id::unique("preset_resume").with(index);
    let resume_label = match resume {
        PanelResume::Fresh => "Fresh",
        PanelResume::Last => "Last",
        PanelResume::Session { .. } => "Session",
    };
    egui::ComboBox::from_id_salt(resume_id)
        .selected_text(resume_label)
        .width(80.0)
        .show_ui(ui, |ui| {
            if ui.selectable_value(resume, PanelResume::Fresh, "Fresh").changed() {
                changed = true;
            }
            if ui.selectable_value(resume, PanelResume::Last, "Last").changed() {
                changed = true;
            }
        });
    changed
}
