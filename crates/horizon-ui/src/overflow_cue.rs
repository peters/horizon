//! The fade at the right edge of a box that has more text to the right.

use egui::scroll_area::ScrollAreaOutput;
use egui::{Color32, Rect, Ui, pos2};

use crate::theme;

const FADE_WIDTH: f32 = 22.0;

/// Paint the fade over the right edge of `area` while text continues there.
///
/// `text_height` is the height of the text in view. The caller gives it,
/// because `inner_rect` has the space that was left before the text. In the
/// transcript no space is left, and that height is zero or negative.
pub(crate) fn paint_horizontal_overflow_cue<R>(
    ui: &Ui,
    area: &ScrollAreaOutput<R>,
    text_height: f32,
    bg: Color32,
    zoom: f32,
) {
    let inner = area.inner_rect;
    let bottom = inner.min.y + text_height;
    let scroll_x = area.state.clamped_offset().x;
    if area.content_size.x <= inner.width() + 1.0 || scroll_x + inner.width() >= area.content_size.x - 1.0 {
        return;
    }
    let fade_w = (FADE_WIDTH * zoom).min(inner.width() * 0.25);
    if fade_w <= 2.0 {
        return;
    }
    let steps = 4u8;
    let step_w = fade_w / f32::from(steps);
    for step in 0..steps {
        let frac = (f32::from(step) + 1.0) / f32::from(steps);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let fill = theme::alpha(bg, (frac * frac * 215.0).round().clamp(0.0, 255.0) as u8);
        let x0 = inner.max.x - fade_w + f32::from(step) * step_w;
        let strip = Rect::from_min_max(pos2(x0, inner.min.y), pos2(x0 + step_w + 0.5, bottom));
        ui.painter().rect_filled(strip, 0.0, fill);
    }
}
