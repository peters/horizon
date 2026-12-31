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
                RemoteRecoveryStatus::Pending
                    | RemoteRecoveryStatus::InUse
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

            if matches!(
                allocation.status,
                RemoteRecoveryStatus::Pending | RemoteRecoveryStatus::Reconciling
            ) {
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
        }
    });
}

fn render_allocation_copy(ui: &mut Ui, title: &str, message: &str) {
    ui.add(egui::Label::new(RichText::new(title).size(13.0).color(theme::FG()).strong()).wrap());
    ui.add_space(2.0);
    ui.add(egui::Label::new(RichText::new(message).size(12.5).color(theme::FG_SOFT())).wrap());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_egui::DiscardTextures as _;

    fn summary(reference: &str, status: RemoteRecoveryStatus) -> RemoteAllocationSummary {
        RemoteAllocationSummary {
            reference: reference.to_string(),
            provider: "fixture".to_string(),
            status,
            message: status.message().to_string(),
        }
    }

    fn collect_shape_texts(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text_shape) => out.push(text_shape.galley.text().to_owned()),
            egui::Shape::Vec(shapes) => {
                for inner in shapes {
                    collect_shape_texts(inner, out);
                }
            }
            _ => {}
        }
    }

    fn render_summary(item: RemoteAllocationSummary) -> (Vec<(String, bool)>, Vec<String>) {
        let mut allocations = RemoteAllocations::default();
        let summaries = [item];
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let output = ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 200.0))),
                    ..egui::RawInput::default()
                },
                |ui| render_card(ui, &mut allocations, &summaries),
            )
            .discard_textures();
        let buttons = output
            .platform_output
            .accesskit_update
            .expect("accesskit tree")
            .nodes
            .into_iter()
            .filter_map(|(_, node)| Some((node.label()?.to_owned(), node.is_disabled())))
            .collect();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_shape_texts(&clipped.shape, &mut texts);
        }
        (buttons, texts)
    }

    #[test]
    fn remote_recovery_card_disables_reconcile_while_pending_or_in_use_and_omits_close_prompt() {
        let (pending_buttons, pending_texts) = render_summary(summary("ref-pending", RemoteRecoveryStatus::Pending));
        assert!(
            pending_buttons
                .iter()
                .any(|(label, disabled)| label == "Reconcile" && *disabled),
            "pending allocation must keep Reconcile disabled: {pending_buttons:?}"
        );
        assert!(
            pending_texts
                .iter()
                .any(|text| text.contains("waiting for a provider response")),
            "pending allocation must explain driver wait: {pending_texts:?}"
        );
        assert!(
            !pending_texts
                .iter()
                .any(|text| text.to_ascii_lowercase().contains("close the panel first")),
            "pending allocation without a panel must not instruct closing a panel: {pending_texts:?}"
        );

        let (in_use_buttons, in_use_texts) = render_summary(summary("ref-live", RemoteRecoveryStatus::InUse));
        assert!(
            in_use_buttons
                .iter()
                .any(|(label, disabled)| label == "Reconcile" && *disabled),
            "live panel allocation must keep Reconcile disabled: {in_use_buttons:?}"
        );
        assert!(
            in_use_texts.iter().any(|text| text.contains("close the panel first")),
            "live panel allocation must show close-panel instruction: {in_use_texts:?}"
        );

        let (unresolved_buttons, _) = render_summary(summary("ref-unresolved", RemoteRecoveryStatus::Unresolved));
        assert!(
            unresolved_buttons
                .iter()
                .any(|(label, disabled)| label == "Reconcile" && !*disabled),
            "unresolved allocation must enable Reconcile: {unresolved_buttons:?}"
        );
    }
}
