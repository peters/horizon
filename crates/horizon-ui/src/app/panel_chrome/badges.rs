use egui::{Color32, CornerRadius, Id, Pos2, Rect, Stroke, StrokeKind, Vec2};
use horizon_core::{PanelId, SshConnectionStatus};

use crate::badge;
use crate::theme;

use super::super::util::{format_compact_count, usize_to_f32};

#[derive(Clone, Copy)]
pub(super) struct HistoryMeter {
    pub(super) panel_id: PanelId,
    pub(super) titlebar_rect: Rect,
    pub(super) close_rect: Rect,
    pub(super) accent: Color32,
    pub(super) history_size: usize,
    pub(super) scrollback_limit: usize,
    pub(super) focused: bool,
}

/// Painter-drawn pill showing the short session id of the agent bound to the
/// panel, styled after the history meter badge.
#[profiling::function]
pub(super) fn paint_session_badge(
    painter: &egui::Painter,
    badge_rect: Rect,
    accent: Color32,
    session_id: &str,
    focused: bool,
) {
    badge::paint_badge(
        painter,
        badge_rect,
        badge::BadgeStyle {
            radius: 4,
            fill: theme::alpha(
                theme::blend(theme::BG_ELEVATED(), accent, 0.10),
                if focused { 200 } else { 160 },
            ),
            stroke: Stroke::new(
                1.0_f32,
                theme::alpha(theme::blend(theme::BORDER_SUBTLE(), accent, 0.34), 150),
            ),
            stroke_kind: StrokeKind::Inside,
        },
    );
    painter.text(
        badge_rect.center(),
        egui::Align2::CENTER_CENTER,
        session_id,
        egui::FontId::monospace(10.5),
        if focused { theme::FG_SOFT() } else { theme::FG_DIM() },
    );
}

fn quantized_history_ratio(history_size: usize, scrollback_limit: usize, track_width: f32) -> f32 {
    if scrollback_limit == 0 || history_size == 0 {
        return 0.0;
    }
    let ratio = (usize_to_f32(history_size) / usize_to_f32(scrollback_limit)).clamp(0.0, 1.0);
    if ratio >= 1.0 {
        return 1.0;
    }
    let steps = (track_width * 2.0).round().max(1.0);
    ((ratio * steps).round().max(1.0) / steps).clamp(0.0, 1.0)
}

#[profiling::function]
pub(super) fn paint_history_meter(ui: &egui::Ui, painter: &egui::Painter, meter: HistoryMeter) {
    let badge_rect = panel_history_badge_rect(meter.titlebar_rect, meter.close_rect);
    let track_rect = Rect::from_min_max(
        Pos2::new(badge_rect.min.x + 8.0, badge_rect.max.y - 5.0),
        Pos2::new(badge_rect.max.x - 8.0, badge_rect.max.y - 3.0),
    );
    let ratio = quantized_history_ratio(meter.history_size, meter.scrollback_limit, track_rect.width());
    let animated_ratio =
        ui.ctx()
            .animate_value_with_time(Id::unique(("panel_history_ratio", meter.panel_id.0)), ratio, 0.16);
    let fill_width = track_rect.width() * animated_ratio.clamp(0.0, 1.0);
    let fill_rect = Rect::from_min_max(
        track_rect.min,
        Pos2::new(track_rect.min.x + fill_width, track_rect.max.y),
    );
    let history_text = format!(
        "{}/{}",
        format_compact_count(meter.history_size),
        format_compact_count(meter.scrollback_limit)
    );

    painter.rect_filled(
        badge_rect,
        CornerRadius::same(7),
        theme::alpha(
            theme::blend(theme::BG_ELEVATED(), meter.accent, 0.10),
            if meter.focused { 214 } else { 184 },
        ),
    );
    painter.rect_stroke(
        badge_rect,
        CornerRadius::same(7),
        Stroke::new(
            1.0_f32,
            theme::alpha(theme::blend(theme::BORDER_SUBTLE(), meter.accent, 0.34), 180),
        ),
        StrokeKind::Outside,
    );
    painter.rect_filled(track_rect, CornerRadius::same(2), theme::alpha(theme::FG_DIM(), 52));
    if fill_width > 0.0 {
        painter.rect_filled(
            fill_rect,
            CornerRadius::same(2),
            theme::alpha(
                theme::blend(theme::ACCENT(), meter.accent, 0.35),
                if meter.focused { 224 } else { 188 },
            ),
        );
    }
    painter.text(
        Pos2::new(badge_rect.center().x, badge_rect.center().y - 2.0),
        egui::Align2::CENTER_CENTER,
        history_text,
        egui::FontId::monospace(10.5),
        if meter.history_size > 0 {
            theme::FG_SOFT()
        } else {
            theme::FG_DIM()
        },
    );
}

#[profiling::function]
pub(super) fn paint_ssh_status_badge(
    painter: &egui::Painter,
    titlebar_rect: Rect,
    close_rect: Rect,
    has_history_meter: bool,
    status: SshConnectionStatus,
    ssh_status_attempt: Option<u32>,
) {
    let color = ssh_status_color(status);
    let attempt_label = if matches!(status, SshConnectionStatus::Reconnecting) {
        ssh_status_attempt.and_then(SshConnectionStatus::reconnecting_label)
    } else {
        None
    };
    let badge_text = attempt_label.as_deref().unwrap_or_else(|| status.label());
    let font = egui::FontId::proportional(10.0);
    let badge_right = if has_history_meter {
        panel_history_badge_rect(titlebar_rect, close_rect).min.x - 6.0
    } else {
        close_rect.min.x - 8.0
    };
    let text_width = painter
        .layout_no_wrap(badge_text.to_string(), font.clone(), color)
        .size()
        .x;
    let badge_width = text_width + 16.0;
    let badge_height = 18.0;
    let badge_left = (badge_right - badge_width).max(titlebar_rect.min.x + 60.0);
    let badge_rect = Rect::from_min_size(
        Pos2::new(badge_left, titlebar_rect.center().y - badge_height * 0.5),
        Vec2::new(badge_right - badge_left, badge_height),
    );

    painter.rect_filled(
        badge_rect,
        CornerRadius::same(4),
        Color32::from_rgba_unmultiplied(color.r() / 6, color.g() / 6, color.b() / 6, 72),
    );
    painter.rect_stroke(
        badge_rect,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, theme::alpha(color, 140)),
        StrokeKind::Inside,
    );
    painter.text(
        badge_rect.center(),
        egui::Align2::CENTER_CENTER,
        badge_text,
        font,
        color,
    );
}

fn ssh_status_color(status: SshConnectionStatus) -> Color32 {
    match status {
        SshConnectionStatus::Connecting | SshConnectionStatus::Reconnecting => theme::PALETTE_YELLOW(),
        SshConnectionStatus::Connected => theme::PALETTE_GREEN(),
        SshConnectionStatus::Disconnected => theme::PALETTE_RED(),
    }
}

pub(super) fn panel_history_badge_rect(titlebar_rect: Rect, close_rect: Rect) -> Rect {
    let width = if cfg!(target_os = "linux") && titlebar_rect.width() < 380.0 {
        56.0
    } else {
        96.0
    };
    let badge_size = Vec2::new(width, 20.0);
    Rect::from_center_size(
        Pos2::new(close_rect.min.x - (badge_size.x * 0.5) - 10.0, titlebar_rect.center().y),
        badge_size,
    )
}

#[cfg(test)]
mod tests {
    use egui::Color32;
    use horizon_core::AgentStatus;

    use super::super::tests::{approx_eq, test_chrome};
    use super::{HistoryMeter, paint_history_meter, quantized_history_ratio};

    #[test]
    fn history_meter_quantizes_sub_pixel_scrollback_increments() {
        use crate::test_egui::DiscardTextures;

        let track_width = 40.0;
        assert!(approx_eq(quantized_history_ratio(0, 10_000, track_width), 0.0));
        assert!(quantized_history_ratio(1, 10_000, track_width) > 0.0);
        assert!(
            approx_eq(
                quantized_history_ratio(100, 10_000, track_width),
                quantized_history_ratio(101, 10_000, track_width),
            ),
            "single-line scrollback growth on a 10k buffer must stay on the same half-point step"
        );
        assert!(approx_eq(quantized_history_ratio(10_000, 10_000, track_width), 1.0));

        let ctx = egui::Context::default();
        let chrome = test_chrome(AgentStatus::Working);
        let accent = Color32::from_rgb(120, 170, 255);

        let run_meter = |time: f64, history_size: usize| -> std::time::Duration {
            let input = egui::RawInput {
                time: Some(time),
                ..egui::RawInput::default()
            };
            let output = ctx
                .run_ui(input, |ui| {
                    let painter = ui.painter();
                    paint_history_meter(
                        ui,
                        painter,
                        HistoryMeter {
                            panel_id: horizon_core::PanelId(42),
                            titlebar_rect: chrome.titlebar_rect,
                            close_rect: chrome.close_rect,
                            accent,
                            focused: true,
                            history_size,
                            scrollback_limit: 10_000,
                        },
                    );
                })
                .discard_textures();
            output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
        };

        // Settle initial Context passes and the 160 ms meter animation at 100 lines.
        let _ = run_meter(0.0, 0);
        let mut settled_delay = std::time::Duration::ZERO;
        for step in 1..=8_u32 {
            settled_delay = run_meter(f64::from(step) * 0.1, 100);
            if !settled_delay.is_zero() {
                break;
            }
        }
        assert!(!settled_delay.is_zero(), "settled meter must not request 0ns repaint");

        // Advancing by 1 line (100 -> 101 -> 102) must NOT restart a 0ns animation.
        assert!(!run_meter(1.016, 101).is_zero());
        assert!(!run_meter(1.032, 102).is_zero());

        // A visible jump (102 -> 5000) still animates smoothly.
        assert!(run_meter(1.048, 5_000).is_zero());
    }
}
