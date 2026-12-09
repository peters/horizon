//! Developer settings tab: in-memory simulated network link for away Device Sync connections.

use std::time::Duration;

use egui::{Align, CornerRadius, Frame, Layout, Margin, RichText, Role, Sense, Stroke, Ui, Vec2, WidgetInfo};
use horizon_core::sync::{ProfileName, SimulatedLinkRequest, SimulatedLinkStatus};

use super::widgets::{self, SegmentOption};
use crate::app::sync::ui::{SIMULATED_LINK_REDRAW, format_simulated_link_remaining};
use crate::theme;

const DEVELOPER_MAX_WIDTH: f32 = 760.0;
const DISABLED_REASON: &str = "Available only while connected to a home as an away device.";
const FOOTER_NOTE: &str = "Applies only to the active away connection in memory. Never saved to settings, and clears automatically when the timer ends or Horizon restarts.";

pub(super) const DURATION_OPTIONS: [SegmentOption<Duration>; 3] = [
    SegmentOption {
        value: Duration::from_mins(15),
        label: "15 min",
        disabled_reason: None,
    },
    SegmentOption {
        value: SimulatedLinkRequest::DEFAULT_DURATION,
        label: "1 h",
        disabled_reason: None,
    },
    SegmentOption {
        value: Duration::from_hours(4),
        label: "4 h",
        disabled_reason: None,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Start { profile: ProfileName, duration: Duration },
    Stop,
}

pub(super) struct DeveloperPanel {
    pub has_away_connection: bool,
    pub active: Option<SimulatedLinkStatus>,
    pub selected_profile: Option<ProfileName>,
    pub selected_duration: Duration,
    pub action: Option<Action>,
    seeded_from_active: bool,
}

impl Default for DeveloperPanel {
    fn default() -> Self {
        Self {
            has_away_connection: false,
            active: None,
            selected_profile: None,
            selected_duration: SimulatedLinkRequest::DEFAULT_DURATION,
            action: None,
            seeded_from_active: false,
        }
    }
}

impl DeveloperPanel {
    pub(super) fn sync_runtime(&mut self, has_away_connection: bool, active: Option<SimulatedLinkStatus>) {
        self.has_away_connection = has_away_connection;
        self.active = active;
        if !self.seeded_from_active {
            self.selected_profile = active.and_then(SimulatedLinkStatus::profile);
            self.seeded_from_active = true;
        }
    }

    pub(super) fn render(&mut self, ui: &mut Ui) {
        if self.active.is_some() {
            ui.ctx().request_repaint_after(SIMULATED_LINK_REDRAW);
        }
        let content_width = ui.available_width().clamp(1.0, DEVELOPER_MAX_WIDTH);
        ui.allocate_ui_with_layout(Vec2::new(content_width, 0.0), Layout::top_down(Align::LEFT), |ui| {
            ui.set_width(content_width);
            let active = self.active;
            let mut header_badge = |ui: &mut Ui| {
                if active.is_some() {
                    widgets::status_tag(ui, "Active", theme::PALETTE_YELLOW());
                }
            };
            widgets::card(ui, "SIMULATE NETWORK", Some(&mut header_badge), |ui, scope| {
                if !self.has_away_connection {
                    scope.body_row(ui, |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(DISABLED_REASON).color(theme::FG_SOFT()).size(12.5)).wrap(),
                        );
                    });
                } else if let Some(status) = self.active {
                    scope.body_row(ui, |ui| {
                        let summary = format_active_summary(status);
                        ui.add(
                            egui::Label::new(RichText::new(summary).color(theme::PALETTE_YELLOW()).size(12.5)).wrap(),
                        );
                    });
                }

                scope.body_row(ui, |ui| {
                    ui.add_enabled_ui(self.has_away_connection, |ui| {
                        ui.label(RichText::new("Profile").color(theme::FG()).size(13.0).strong());
                        ui.add_space(6.0);
                        render_profile_choice(
                            ui,
                            None,
                            "Off",
                            "Direct connection to the home.",
                            &mut self.selected_profile,
                        );
                        for profile in ProfileName::ALL {
                            ui.add_space(4.0);
                            let summary = profile.profile().one_line_summary();
                            render_profile_choice(
                                ui,
                                Some(profile),
                                profile.as_str(),
                                &summary,
                                &mut self.selected_profile,
                            );
                        }
                    });
                });

                scope.setting_row(
                    ui,
                    "Duration",
                    "Automatically stops and reconnects directly when the timer expires.",
                    None,
                    190.0,
                    |ui| {
                        ui.add_enabled_ui(self.has_away_connection, |ui| {
                            let _ = widgets::segmented_choice(
                                ui,
                                "dev_sim_duration",
                                &mut self.selected_duration,
                                &DURATION_OPTIONS,
                            );
                        });
                    },
                );

                scope.body_row(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let can_start = self.has_away_connection && self.selected_profile.is_some();
                        if widgets::primary_button(ui, "Start", can_start).clicked()
                            && let Some(profile) = self.selected_profile
                        {
                            self.action = Some(Action::Start {
                                profile,
                                duration: self.selected_duration,
                            });
                        }
                        let can_stop = self.has_away_connection && self.active.is_some();
                        if widgets::secondary_button_enabled(ui, "Stop", can_stop).clicked() {
                            self.selected_profile = None;
                            self.action = Some(Action::Stop);
                        }
                    });
                });

                scope.note_row(ui, FOOTER_NOTE);
            });
        });
    }
}

fn format_active_summary(status: SimulatedLinkStatus) -> String {
    let rem = format_simulated_link_remaining(status.remaining);
    let detail = if status.profile().is_none() {
        format!("custom ({})", status.spec.one_line_summary())
    } else {
        status.label().to_owned()
    };
    if let Some(sched) = status.schedule {
        let step_rem = format_simulated_link_remaining(sched.step_remaining);
        format!(
            "Active: {detail}, step {}/{} ({step_rem} in step, {rem} total left). Click Stop or the toolbar badge to reconnect directly.",
            sched.step, sched.total_steps
        )
    } else {
        format!("Active: {detail} ({rem} left). Click Stop or the toolbar badge to reconnect directly.")
    }
}

fn render_profile_choice(
    ui: &mut Ui,
    value: Option<ProfileName>,
    name: &str,
    summary: &str,
    selected: &mut Option<ProfileName>,
) {
    let is_selected = *selected == value;
    let enabled = ui.is_enabled();
    let (fill, stroke) = if is_selected {
        (theme::PANEL_BG_ALT(), Stroke::new(1.0, theme::ACCENT()))
    } else {
        (theme::BG(), Stroke::new(1.0, theme::BORDER_SUBTLE()))
    };
    let response = Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                let center = dot_rect.center();
                let ring_color = if is_selected {
                    theme::ACCENT()
                } else {
                    theme::BORDER_STRONG()
                };
                ui.painter().circle_stroke(center, 5.5, Stroke::new(1.5, ring_color));
                if is_selected {
                    ui.painter().circle_filled(center, 2.8, theme::ACCENT());
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let mut label = RichText::new(name).size(12.5).color(theme::FG());
                    if is_selected {
                        label = label.strong();
                    }
                    ui.label(label);
                    ui.add(egui::Label::new(RichText::new(summary).size(11.5).color(theme::FG_SOFT())).wrap());
                });
            });
        })
        .response
        .interact(Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::RadioButton, enabled, is_selected, name));
    if enabled {
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        if response.clicked() {
            *selected = value;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_options_stay_within_core_bounds_and_include_default() {
        for option in DURATION_OPTIONS {
            assert!(option.value >= SimulatedLinkRequest::MIN_DURATION);
            assert!(option.value <= SimulatedLinkRequest::MAX_DURATION);
            assert_eq!(SimulatedLinkRequest::clamp_duration(option.value), option.value);
        }
        assert!(
            DURATION_OPTIONS
                .iter()
                .any(|option| option.value == SimulatedLinkRequest::DEFAULT_DURATION)
        );
    }

    #[test]
    fn panel_defaults_to_core_default_duration_and_seeds_from_active() {
        use horizon_core::sync::{CustomLinkParams, LinkSpec, ScheduleStepStatus};

        let mut panel = DeveloperPanel::default();
        assert_eq!(panel.selected_duration, SimulatedLinkRequest::DEFAULT_DURATION);
        assert_eq!(panel.selected_profile, None);

        panel.sync_runtime(
            true,
            Some(SimulatedLinkStatus {
                spec: LinkSpec::Profile(ProfileName::Satellite),
                remaining: Duration::from_mins(42),
                schedule: None,
            }),
        );
        assert_eq!(panel.selected_profile, Some(ProfileName::Satellite));
        assert!(panel.has_away_connection);

        let custom = CustomLinkParams::validated(250, 30, 2.0, Some(300), None, None, None).expect("custom");
        let custom_summary = format_active_summary(SimulatedLinkStatus {
            spec: LinkSpec::Custom(custom),
            remaining: Duration::from_mins(10),
            schedule: Some(ScheduleStepStatus {
                step: 2,
                total_steps: 3,
                step_remaining: Duration::from_secs(30),
            }),
        });
        assert!(custom_summary.contains("custom"));
        assert!(custom_summary.contains("step 2/3"));
        assert!(custom_summary.contains("250 ms +- 30 ms"));
    }
}
