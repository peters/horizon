//! Destination cues shared by the wide menu, compact switcher and page header.

use egui::{Align, Color32, CornerRadius, Frame, Layout, Margin, Pos2, Rect, RichText, Stroke, StrokeKind, Ui, Vec2};

use super::menu::SettingsTab;
use crate::theme::{self, ResolvedTheme};

pub(super) fn accent(remote: bool) -> Color32 {
    match (remote, theme::current_theme()) {
        (true, ResolvedTheme::Dark) => Color32::from_rgb(135, 222, 196),
        (false, ResolvedTheme::Dark) => Color32::from_rgb(158, 191, 255),
        (true, ResolvedTheme::Light) => Color32::from_rgb(0, 98, 79),
        (false, ResolvedTheme::Light) => Color32::from_rgb(36, 80, 152),
    }
}

fn icon(ui: &mut Ui, remote: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), egui::Sense::hover());
    let painter = ui.painter();
    let at = |x, y| rect.min + Vec2::new(x, y);
    let pen = Stroke::new(1.5, accent(remote));
    let frame = |a: Pos2, b: Pos2| {
        painter.rect_stroke(Rect::from_min_max(a, b), CornerRadius::same(2), pen, StrokeKind::Middle);
    };
    if remote {
        for y in [2., 11.] {
            frame(at(1., y), at(19., y + 6.));
            painter.circle_filled(at(5., y + 3.), 1., pen.color);
        }
    } else {
        frame(at(2., 2.), at(18., 14.));
        painter.line_segment([at(1., 17.), at(19., 17.)], pen);
    }
}

pub(super) fn heading(ui: &mut Ui, remote: bool, name: &str) {
    ui.add_space(if remote { 12. } else { 2. });
    if remote {
        ui.separator();
        ui.add_space(8.);
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 9.;
        ui.add_space(8.);
        icon(ui, remote);
        let label = if remote {
            &format!("Home · {name}")
        } else {
            "This device"
        };
        ui.add(egui::Label::new(RichText::new(label).size(14.).strong().color(accent(remote))).truncate())
            .on_hover_text(label);
    });
    ui.add_space(6.);
}

pub(super) fn switch(ui: &mut Ui, remote: bool, name: &str) -> bool {
    let mut switched = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.;
        let width = (ui.available_width() - 6.).max(2.) / 2.;
        let home_name = format!("Home · {name}");
        for (home, label) in [(false, "This device"), (true, home_name.as_str())] {
            let color = accent(home);
            let active = remote == home;
            let response = ui.add_sized(
                [width, 30.],
                egui::Button::new(
                    RichText::new(label)
                        .color(if active { color } else { theme::FG_SOFT() })
                        .strong()
                        .size(13.),
                )
                .truncate()
                .fill(if active { theme::alpha(color, 30) } else { theme::BG() })
                .stroke(Stroke::NONE)
                .corner_radius(7),
            );
            switched |= response.on_hover_text(label).clicked() && !active;
        }
    });
    switched
}

pub(super) fn banner(ui: &mut Ui, tab: SettingsTab, home: &super::home::HomePage) {
    let name = home.name().unwrap_or_default();
    let remote = tab.on_home();
    let color = accent(remote);
    let inactive = remote && home.unavailable();
    let title = if inactive {
        format!("Home · {name}")
    } else if tab == SettingsTab::HomeConnections {
        format!("Test on {name}")
    } else if remote {
        format!("Stored only on {name}")
    } else {
        "Stored only on this device".into()
    };
    let detail = match tab {
        _ if inactive => "Home settings are unavailable. Nothing will be saved on this device.",
        SettingsTab::HomeSecrets => {
            "Only new agents on this home receive the values. This device can only request names and status."
        }
        SettingsTab::Secrets => {
            "Only new agents on this device receive the values. Connecting never copies them to a home."
        }
        SettingsTab::HomeStreaming => "Changes save automatically. Restart the home service to apply them.",
        SettingsTab::HomeAgents => "Changes save automatically and apply to all devices connected to this home.",
        SettingsTab::HomeBrowserRoutes => {
            "Choose a route in a browser panel's toolbar or menu. Agents see route names, never proxy addresses."
        }
        SettingsTab::HomeConnections => {
            "Test accounts are optional. Start a project or an agent without connecting an account."
        }
        SettingsTab::Developer => "Network simulation is temporary. It stops when the session ends.",
        SettingsTab::RemoteBrowsers => {
            "This device manages browser profiles. Credentials can also use its OS store or the current session."
        }
        _ => tab.meta().lead,
    };
    Frame::NONE
        .fill(theme::alpha(color, 24))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(14, 11))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.;
                icon(ui, remote);
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 3.;
                    ui.add(
                        egui::Label::new(
                            RichText::new(if matches!(tab, SettingsTab::Developer | SettingsTab::RemoteBrowsers) {
                                "This device only"
                            } else {
                                &title
                            })
                            .size(14.)
                            .strong()
                            .color(color),
                        )
                        .wrap(),
                    );
                    ui.add(egui::Label::new(RichText::new(detail).size(12.5).color(theme::FG_SOFT())).wrap());
                });
            });
        });
}
