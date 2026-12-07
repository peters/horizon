use std::time::Duration;

use egui::{Align, Layout, RichText, Ui, Vec2};
use horizon_core::browser::RemoteRecoveryStatus;
use horizon_core::browser::remote_recovery::{RemoteAllocationSummary, RemoteAllocations};

use super::widgets;
use crate::theme;

pub(super) fn render_card(ui: &mut Ui, allocations: &mut RemoteAllocations, summaries: &[RemoteAllocationSummary]) {
    widgets::card(ui, "REMOTE ALLOCATIONS", None, |ui, scope| {
        for allocation in summaries {
            let enabled = !matches!(
                allocation.status,
                RemoteRecoveryStatus::InUse
                    | RemoteRecoveryStatus::Reconciling
                    | RemoteRecoveryStatus::Released
                    | RemoteRecoveryStatus::IdentityUnavailable
            );
            let title = format!("{} · {}", allocation.provider, allocation.reference);

            scope.body_row(ui, |ui| {
                let inner_width = ui.available_width().max(1.0);
                if inner_width >= 380.0 {
                    ui.horizontal(|ui| {
                        ui.set_width(inner_width);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if widgets::secondary_button_enabled(ui, "Reconcile", enabled).clicked() {
                                let _ = allocations.reconcile(&allocation.reference, None);
                            }
                            let remaining = (ui.available_width() - 12.0).max(1.0);
                            ui.allocate_ui_with_layout(
                                Vec2::new(remaining, 0.0),
                                Layout::top_down(Align::LEFT),
                                |ui| {
                                    ui.set_width(remaining);
                                    render_allocation_copy(ui, &title, &allocation.message);
                                },
                            );
                        });
                    });
                } else {
                    render_allocation_copy(ui, &title, &allocation.message);
                    ui.add_space(8.0);
                    if widgets::secondary_button_enabled(ui, "Reconcile", enabled).clicked() {
                        let _ = allocations.reconcile(&allocation.reference, None);
                    }
                }
            });

            if allocation.status == RemoteRecoveryStatus::Reconciling {
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
        }
    });
}

fn render_allocation_copy(ui: &mut Ui, title: &str, message: &str) {
    ui.add(egui::Label::new(RichText::new(title).size(13.0).color(theme::FG()).strong()).wrap());
    ui.add_space(2.0);
    ui.add(egui::Label::new(RichText::new(message).size(12.0).color(theme::FG_SOFT())).wrap());
}
