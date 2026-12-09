//! Reusable `A4` popover header status pill and the three Device Sync status banners
//! built strictly from `theme.rs` tokens and `docs/design/guidelines.md` status-frame recipes.

use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Label, Layout, Margin, Pos2, RichText, Sense,
    Shape, Stroke, StrokeKind, Ui, Vec2,
};

use super::state::SyncBannerKind;
use super::toolbar::format_simulated_link_remaining;
use super::{SyncVisualState, sync_state_color};
use crate::theme;
use horizon_core::sync::SimulatedLinkStatus;

/// Action emitted by [`render_sync_banner`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app::sync) enum SyncBannerAction {
    None,
    Retry,
}

/// Render the `A4` popover header pill with a leading colored dot and status label.
pub(in crate::app::sync) fn render_status_pill(ui: &mut Ui, label: &str, state: SyncVisualState) {
    let dot_color = sync_state_color(state);
    let text_color = match state {
        SyncVisualState::Offline => theme::FG_SOFT(),
        _ => dot_color,
    };
    let font = FontId::proportional(10.5);
    let text_w = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), text_color)
        .size()
        .x;
    let width = (text_w + 26.0).ceil();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::hover());
    let p = ui.painter();
    let fill = match state {
        SyncVisualState::Offline => theme::PANEL_BG_ALT(),
        _ => theme::alpha(dot_color, 28),
    };
    let stroke_color = match state {
        SyncVisualState::Offline => theme::alpha(theme::BORDER_SUBTLE(), 200),
        _ => theme::alpha(dot_color, 110),
    };
    p.rect_filled(rect, CornerRadius::same(11), fill);
    p.rect_stroke(
        rect,
        CornerRadius::same(11),
        Stroke::new(1.0, stroke_color),
        StrokeKind::Inside,
    );
    p.circle_filled(Pos2::new(rect.min.x + 10.0, rect.center().y), 3.0, dot_color);
    p.text(
        Pos2::new(rect.min.x + 17.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        text_color,
    );
}

/// Render a warning banner for an active simulated network link with a one-click Stop button.
/// Returns `true` when the Stop button is clicked.
pub(in crate::app::sync) fn render_simulated_link_banner(ui: &mut Ui, status: SimulatedLinkStatus) -> bool {
    let mut stop_clicked = false;
    let tint = theme::PALETTE_YELLOW();
    let title = if let Some(sched) = status.schedule {
        format!(
            "Simulated: {} · step {}/{} ({} left)",
            status.label(),
            sched.step,
            sched.total_steps,
            format_simulated_link_remaining(status.remaining)
        )
    } else {
        format!(
            "Simulated: {} ({} left)",
            status.label(),
            format_simulated_link_remaining(status.remaining)
        )
    };
    let body = status.spec.one_line_summary();
    Frame::new()
        .fill(theme::alpha(tint, 24))
        .corner_radius(CornerRadius::same(10))
        .stroke(Stroke::new(1.0, theme::alpha(tint, 100)))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                paint_warning_triangle(ui, tint);
                let text_width = (ui.available_width() - 68.0).max(120.0);
                ui.allocate_ui_with_layout(Vec2::new(text_width, 0.0), Layout::top_down(Align::LEFT), |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(Label::new(RichText::new(title).size(12.0).strong().color(tint)).wrap());
                    ui.add(Label::new(RichText::new(body).size(11.0).color(theme::FG_SOFT())).wrap());
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let btn = egui::Button::new(RichText::new("Stop").size(11.5).color(theme::FG()))
                        .fill(theme::PANEL_BG_ALT())
                        .stroke(Stroke::new(1.0, theme::alpha(theme::BORDER_SUBTLE(), 210)))
                        .corner_radius(CornerRadius::same(7))
                        .min_size(Vec2::new(52.0, 26.0));
                    if ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        stop_clicked = true;
                    }
                });
            });
        });
    stop_clicked
}

/// Render one of the three `A4` banners (or an inline error notice) below the popover header.
pub(in crate::app::sync) fn render_sync_banner(ui: &mut Ui, banner: &SyncBannerKind) -> SyncBannerAction {
    match banner {
        SyncBannerKind::UnreachableHome { home_name } => render_status_banner_frame(
            ui,
            theme::PALETTE_RED(),
            &format!("Cannot reach {home_name}"),
            "Make sure that Tailscale is on.",
            true,
        ),
        SyncBannerKind::HomeOffline { home_name } => render_status_banner_frame(
            ui,
            theme::PALETTE_YELLOW(),
            &format!("{home_name} is offline"),
            "You see its last output. The board connects again when the home starts.",
            false,
        ),
        SyncBannerKind::TailscaleOffOnHome => render_status_banner_frame(
            ui,
            theme::PALETTE_YELLOW(),
            "Tailscale is not on",
            "Other devices cannot reach this home. Start Tailscale on this computer.",
            false,
        ),
        SyncBannerKind::ErrorMessage { message } => render_error_notice_frame(ui, message),
    }
}

fn render_status_banner_frame(
    ui: &mut Ui,
    tint: Color32,
    title: &str,
    body: &str,
    show_retry: bool,
) -> SyncBannerAction {
    let mut action = SyncBannerAction::None;
    let fill = theme::alpha(tint, 24);
    let stroke = Stroke::new(1.0, theme::alpha(tint, 90));
    Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(10))
        .stroke(stroke)
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                paint_warning_triangle(ui, tint);
                let retry_reserve = if show_retry { 74.0 } else { 0.0 };
                let text_width = (ui.available_width() - retry_reserve).max(120.0);
                ui.allocate_ui_with_layout(Vec2::new(text_width, 0.0), Layout::top_down(Align::LEFT), |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(Label::new(RichText::new(title).size(12.0).strong().color(tint)).wrap());
                    ui.add(Label::new(RichText::new(body).size(11.0).color(theme::FG_SOFT())).wrap());
                });
                if show_retry {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let btn = egui::Button::new(RichText::new("Retry").size(11.5).color(theme::FG()))
                            .fill(theme::PANEL_BG_ALT())
                            .stroke(Stroke::new(1.0, theme::alpha(theme::BORDER_SUBTLE(), 210)))
                            .corner_radius(CornerRadius::same(8))
                            .min_size(Vec2::new(62.0, 26.0));
                        let resp = ui.add(btn).on_hover_cursor(CursorIcon::PointingHand);
                        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Retry"));
                        if resp.clicked() {
                            action = SyncBannerAction::Retry;
                        }
                    });
                }
            });
        });
    action
}

fn render_error_notice_frame(ui: &mut Ui, message: &str) -> SyncBannerAction {
    let tint = theme::PALETTE_RED();
    Frame::new()
        .fill(theme::alpha(tint, 24))
        .corner_radius(CornerRadius::same(10))
        .stroke(Stroke::new(1.0, theme::alpha(tint, 90)))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                paint_warning_triangle(ui, tint);
                ui.add(Label::new(RichText::new(message).size(11.5).color(tint)).wrap());
            });
        });
    SyncBannerAction::None
}

fn paint_warning_triangle(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
    let p = ui.painter();
    let top = Pos2::new(rect.center().x, rect.min.y + 1.5);
    let left = Pos2::new(rect.min.x + 1.5, rect.max.y - 1.5);
    let right = Pos2::new(rect.max.x - 1.5, rect.max.y - 1.5);
    p.add(Shape::closed_line(vec![top, right, left], Stroke::new(1.3, color)));
    p.line_segment(
        [
            Pos2::new(rect.center().x, rect.min.y + 6.0),
            Pos2::new(rect.center().x, rect.max.y - 5.5),
        ],
        Stroke::new(1.3, color),
    );
    p.circle_filled(Pos2::new(rect.center().x, rect.max.y - 3.6), 0.9, color);
}
