//! Row-1 status marks for panel attention states and SSH connection states.

use std::f32::consts::{FRAC_PI_2, TAU};

use egui::text::LayoutJob;
use egui::{Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, Shape, Stroke, Ui, pos2};
use horizon_core::{Attention, SshConnectionStatus};

use crate::theme;
use crate::typeface::{self, Weight};

use super::head::{
    NEEDS_YOU_CHIP_RADIUS, NEEDS_YOU_DIAMOND_SIZE, NEEDS_YOU_PAD_LEFT, STATUS_DOT_DIAMETER, STATUS_MARK_LABEL_GAP,
    WORKING_RING_DIAMETER,
};

const WORKING_RING_STROKE: f32 = 1.5;
const WORKING_TURN_SECONDS: f32 = 1.1;
const WORKING_TRACK_ALPHA: u8 = 70;
const STATUS_FONT_SIZE: f32 = 12.5;
pub(super) const NEEDS_YOU_FONT_SIZE: f32 = 12.5;

/// Picks the higher-contrast ink (`BG` or `FG`) for text and diamond inside the
/// filled `Needs you` chip.
#[must_use]
pub(super) fn needs_you_chip_ink(fill: Color32) -> Color32 {
    let bg = theme::BG();
    let fg = theme::FG();
    if theme::contrast_ratio(bg, fill) >= theme::contrast_ratio(fg, fill) {
        bg
    } else {
        fg
    }
}

/// Paints the unified attention status element inside `rect`.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "time-to-f32 modulo 1.1 s and clamped positive corner radius fit in target types"
)]
#[profiling::function]
pub(super) fn paint_attention_status(
    ui: &Ui,
    painter: &Painter,
    rect: Rect,
    attention: Attention,
    accent: Color32,
    show_word: bool,
    boost: f32,
) {
    let Some(word) = attention.word() else {
        return;
    };
    let cy = rect.center().y;

    match attention {
        Attention::Idle => {}
        Attention::Working => {
            let stroke_w = WORKING_RING_STROKE * boost;
            let ring_d = WORKING_RING_DIAMETER * boost;
            let radius = (ring_d - stroke_w) * 0.5;
            let center = pos2(rect.min.x + ring_d * 0.5, cy);
            painter.circle_stroke(
                center,
                radius,
                Stroke::new(stroke_w, theme::alpha(accent, WORKING_TRACK_ALPHA)),
            );
            let reduced_motion = ui.style().animation_time <= 0.0;
            let start_angle = if reduced_motion {
                -FRAC_PI_2
            } else {
                let time = ui.input(|input| input.time as f32);
                -FRAC_PI_2 + ((time % WORKING_TURN_SECONDS) / WORKING_TURN_SECONDS) * TAU
            };
            paint_quarter_arc(painter, center, radius, start_angle, Stroke::new(stroke_w, accent));
            if show_word {
                let text_x = rect.min.x + (WORKING_RING_DIAMETER + STATUS_MARK_LABEL_GAP) * boost;
                painter.text(
                    pos2(text_x, cy),
                    Align2::LEFT_CENTER,
                    word,
                    FontId::proportional(STATUS_FONT_SIZE * boost),
                    theme::FG_SOFT(),
                );
            }
        }
        Attention::Done => {
            let dot_r = STATUS_DOT_DIAMETER * boost * 0.5;
            painter.circle_filled(pos2(rect.min.x + dot_r, cy), dot_r, theme::PALETTE_GREEN());
            if show_word {
                let text_x = rect.min.x + (STATUS_DOT_DIAMETER + STATUS_MARK_LABEL_GAP) * boost;
                // FG_DIM on PANEL_BG_ALT is below 4.5:1 in both themes (4.15 dark, 3.13 light),
                // so Done uses FG_SOFT (8.70 dark, 6.03 light).
                painter.text(
                    pos2(text_x, cy),
                    Align2::LEFT_CENTER,
                    word,
                    FontId::proportional(STATUS_FONT_SIZE * boost),
                    theme::FG_SOFT(),
                );
            }
        }
        Attention::Background => {
            let stroke_w = 1.25 * boost;
            let dot_d = STATUS_DOT_DIAMETER * boost;
            let dot_r = (dot_d - stroke_w) * 0.5;
            let color = theme::FG_SOFT();
            painter.circle_stroke(pos2(rect.min.x + dot_d * 0.5, cy), dot_r, Stroke::new(stroke_w, color));
            if show_word {
                let text_x = rect.min.x + (STATUS_DOT_DIAMETER + STATUS_MARK_LABEL_GAP) * boost;
                painter.text(
                    pos2(text_x, cy),
                    Align2::LEFT_CENTER,
                    word,
                    FontId::proportional(STATUS_FONT_SIZE * boost),
                    color,
                );
            }
        }
        Attention::NeedsYou => {
            let fill = theme::PALETTE_YELLOW();
            let ink = needs_you_chip_ink(fill);
            let radius = (f32::from(NEEDS_YOU_CHIP_RADIUS) * boost).round().clamp(1.0, 255.0) as u8;
            painter.rect_filled(rect, CornerRadius::same(radius), fill);
            let half = NEEDS_YOU_DIAMOND_SIZE * boost * 0.5;
            let cx = rect.min.x + NEEDS_YOU_PAD_LEFT * boost + half;
            let diamond = vec![
                pos2(cx, cy - half),
                pos2(cx + half, cy),
                pos2(cx, cy + half),
                pos2(cx - half, cy),
            ];
            painter.add(Shape::convex_polygon(diamond, ink, Stroke::NONE));
            let job = LayoutJob::single_section(
                word.to_owned(),
                typeface::format(
                    &FontId::proportional(NEEDS_YOU_FONT_SIZE * boost),
                    ink,
                    Weight::Semibold,
                ),
            );
            let galley = painter.layout_job(job);
            let text_x = rect.min.x + (NEEDS_YOU_PAD_LEFT + NEEDS_YOU_DIAMOND_SIZE + STATUS_MARK_LABEL_GAP) * boost;
            painter.galley(pos2(text_x, cy - galley.size().y * 0.5), galley, Color32::TRANSPARENT);
        }
    }
}

/// Paints the SSH connection status as a scaled dot and plain label (no frame).
#[profiling::function]
pub(super) fn paint_ssh_status(
    painter: &Painter,
    rect: Rect,
    status: SshConnectionStatus,
    ssh_status_attempt: Option<u32>,
    show_word: bool,
    boost: f32,
) {
    let color = ssh_status_color(status);
    let cy = rect.center().y;
    let dot_r = STATUS_DOT_DIAMETER * boost * 0.5;
    painter.circle_filled(pos2(rect.min.x + dot_r, cy), dot_r, color);
    if show_word {
        let label = ssh_status_label(status, ssh_status_attempt);
        let text_x = rect.min.x + (STATUS_DOT_DIAMETER + STATUS_MARK_LABEL_GAP) * boost;
        painter.text(
            pos2(text_x, cy),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(STATUS_FONT_SIZE * boost),
            theme::FG_SOFT(),
        );
    }
}

pub(super) fn ssh_status_label(status: SshConnectionStatus, attempt: Option<u32>) -> std::borrow::Cow<'static, str> {
    if matches!(status, SshConnectionStatus::Reconnecting)
        && let Some(label) = attempt.and_then(SshConnectionStatus::reconnecting_label)
    {
        return std::borrow::Cow::Owned(label);
    }
    std::borrow::Cow::Borrowed(status.label())
}

pub(super) fn ssh_status_color(status: SshConnectionStatus) -> Color32 {
    match status {
        SshConnectionStatus::Connecting | SshConnectionStatus::Reconnecting => theme::PALETTE_YELLOW(),
        SshConnectionStatus::Connected => theme::PALETTE_GREEN(),
        SshConnectionStatus::Disconnected => theme::PALETTE_RED(),
    }
}

fn paint_quarter_arc(painter: &Painter, center: Pos2, radius: f32, start_angle: f32, stroke: Stroke) {
    const STEPS: u8 = 8;
    let mut points = Vec::with_capacity(usize::from(STEPS) + 1);
    for step in 0..=STEPS {
        let t = f32::from(step) / f32::from(STEPS);
        let angle = start_angle + t * FRAC_PI_2;
        points.push(pos2(center.x + radius * angle.cos(), center.y + radius * angle.sin()));
    }
    painter.add(Shape::line(points, stroke));
}

#[cfg(test)]
mod tests {
    use crate::test_egui::with_theme;
    use crate::theme::{self, ResolvedTheme};

    use super::needs_you_chip_ink;

    #[test]
    fn needs_you_chip_meets_wcag_aa_contrast_in_both_themes() {
        for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
            let _guard = with_theme(resolved);
            let fill = theme::PALETTE_YELLOW();
            let ink = needs_you_chip_ink(fill);
            let ratio = theme::contrast_ratio(ink, fill);
            assert!(
                ratio >= 4.5,
                "Needs you chip contrast in {resolved:?} must be >= 4.5:1, got {ratio:.2}"
            );
        }
    }

    #[test]
    fn status_word_meets_wcag_aa_contrast_on_head_surface_in_both_themes() {
        for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
            let _guard = with_theme(resolved);
            let ratio = theme::contrast_ratio(theme::FG_SOFT(), theme::PANEL_BG_ALT());
            assert!(
                ratio >= 4.5,
                "Status word contrast in {resolved:?} must be >= 4.5:1, got {ratio:.2}"
            );
        }
    }
}
