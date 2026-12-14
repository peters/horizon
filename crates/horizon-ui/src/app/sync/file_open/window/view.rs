//! A view of one uploaded texture. Only the visible rectangle changes during a gesture.

use egui::{
    Color32, CursorIcon, Event, InputState, MouseWheelSource, MouseWheelUnit, Pos2, Rect, Response, Role, Stroke,
    StrokeKind, TextureId, Ui, Vec2, WidgetInfo,
};

use super::size::{self, MAX_SCALE};
use crate::theme;

/// Keep the existing zoom distance per wheel step.
const WHEEL_ZOOM: f32 = 0.002;

#[derive(Default)]
pub(in super::super) struct PictureView {
    /// Zero means fit. A manual scale and the offset in file pixels survive a window resize.
    scale: f32,
    offset: Vec2,
    wheel: f32,
    anchor: Pos2,
}

impl PictureView {
    pub(super) fn show(&mut self, ui: &Ui, body: Rect, response: &Response, texture: TextureId, file: Vec2) {
        response.widget_info(|| WidgetInfo::labeled(Role::Image, true, "File preview"));
        let fit = size::fit(body.size(), file, ui.ctx().pixels_per_point());
        let ctx = ui.ctx();
        let dragging = response.is_pointer_button_down_on() || response.dragged();
        // A later layout pass must not replay a drag or another step of the wheel.
        if ctx.current_pass_index() == 0 {
            if response.double_clicked() {
                *self = Self::default();
            } else if response.hovered() || dragging || response.drag_stopped() {
                let pan = dragging || response.drag_stopped();
                let ease = ui.style().animation_time > 0.0;
                let line = ctx.options(|options| options.input_options.line_scroll_speed);
                ui.input(|input| self.update(input, line, pan, body, fit, ease));
            } else {
                self.wheel = 0.0;
            }
        }
        let rect = self.placement(body, file, fit);
        if self.wheel != 0.0 {
            ctx.request_repaint();
        }
        if rect.width() > body.width() || rect.height() > body.height() {
            if dragging {
                ctx.set_cursor_icon(CursorIcon::Grabbing);
            } else if response.hovered() {
                ctx.set_cursor_icon(CursorIcon::Grab);
            }
        }
        let painter = ui.painter().with_clip_rect(body);
        let visible = rect.intersect(body);
        let uv = |p: Pos2| ((p - rect.min) / rect.size()).to_pos2();
        painter.image(
            texture,
            visible,
            Rect::from_min_max(uv(visible.min), uv(visible.max)),
            Color32::WHITE,
        );
        if !rect.contains_rect(body) {
            painter.rect_stroke(rect, 0.0, Stroke::new(1.0, theme::BORDER_SUBTLE()), StrokeKind::Outside);
        }
        let percent = self.scale.max(fit) * 100.0;
        let text = if self.scale > fit {
            format!("{percent:.0} %")
        } else {
            format!("Fit · {percent:.0} %")
        };
        super::chip(ui, body, text);
    }

    fn update(&mut self, input: &InputState, line: f32, pan: bool, body: Rect, fit: f32, ease: bool) {
        if !input.focused {
            self.wheel = 0.0;
            return;
        }
        let center = body.center();
        if let Some(touch) = input.multi_touch() {
            self.wheel = 0.0;
            if body.contains(touch.center_pos) {
                let anchor = touch.center_pos - touch.translation_delta;
                self.zoom_at(touch.zoom_delta, anchor - center, fit);
                self.offset += touch.translation_delta / self.scale.max(fit);
            }
            return;
        }
        if pan {
            // A click-and-drag response waits for the click threshold. Follow the pointer
            // from the press itself so that even a slow drag moves the first few pixels.
            let delta = if input.pointer.any_pressed() {
                input.pointer.total_drag_delta().unwrap_or_default()
            } else {
                input.pointer.delta()
            };
            self.wheel = 0.0;
            self.offset += delta / self.scale.max(fit);
        }
        let Some(pointer) = input.pointer.hover_pos().filter(|pos| body.contains(*pos)) else {
            self.wheel = 0.0;
            return;
        };
        for event in &input.raw.events {
            match event {
                Event::Zoom(factor) => {
                    self.wheel = 0.0;
                    self.zoom_at(*factor, pointer - center, fit);
                }
                Event::MouseWheel {
                    unit,
                    source,
                    delta,
                    modifiers,
                    ..
                } if delta.is_finite() => {
                    let points = match unit {
                        MouseWheelUnit::Point => *delta,
                        MouseWheelUnit::Line => line * *delta,
                        MouseWheelUnit::Page => body.height() * *delta,
                    };
                    let precise = matches!(source, MouseWheelSource::Trackpad | MouseWheelSource::Momentum)
                        || (*source == MouseWheelSource::Unknown && *unit == MouseWheelUnit::Point);
                    let zoom = modifiers.command || modifiers.ctrl;
                    if precise && !zoom {
                        self.wheel = 0.0;
                        self.offset += points / self.scale.max(fit);
                    } else if precise || !ease {
                        self.wheel = 0.0;
                        self.zoom_at((points.y * WHEEL_ZOOM).exp(), pointer - center, fit);
                    } else if points.y != 0.0 {
                        self.anchor = pointer;
                        self.wheel = (self.wheel + points.y * WHEEL_ZOOM).clamp(-4.0, 4.0);
                    }
                }
                _ => {}
            }
        }
        if self.wheel != 0.0 {
            let dt = input.stable_dt.clamp(0.001, 0.1);
            let step = if self.wheel.abs() < 0.001 {
                self.wheel
            } else {
                self.wheel * egui::emath::exponential_smooth_factor(0.95, 0.09, dt)
            };
            self.wheel -= step;
            self.zoom_at(step.exp(), self.anchor - center, fit);
            if self.scale <= fit || self.scale >= MAX_SCALE {
                self.wheel = 0.0;
            }
        }
    }

    fn zoom_at(&mut self, factor: f32, anchor: Vec2, fit: f32) {
        if factor.is_finite() && factor > 0.0 {
            let old = self.scale.max(fit);
            self.scale = (old * factor).clamp(fit, MAX_SCALE);
            // Keep the same file pixel under the pointer until an edge limits the pan.
            self.offset += anchor * (self.scale.recip() - old.recip());
        }
    }

    fn placement(&mut self, body: Rect, file: Vec2, fit: f32) -> Rect {
        if self.scale <= fit {
            self.scale = 0.0;
            self.offset = Vec2::ZERO;
        }
        let scale = self.scale.max(fit);
        let slack = ((file - body.size() / scale) * 0.5).max(Vec2::ZERO);
        self.offset = self.offset.clamp(-slack, slack);
        Rect::from_center_size(body.center() + self.offset * scale, file * scale)
    }
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, Rect, vec2};

    use super::{MAX_SCALE, PictureView};

    #[test]
    fn picture_preview_clamps_each_axis_and_retains_the_file_pixel_at_the_center_on_resize() {
        let mut view = PictureView::default();
        let file = vec2(500.0, 1000.0);
        let body = Rect::from_center_size(Pos2::ZERO, vec2(600.0, 400.0));
        view.zoom_at(3.0, vec2(0.0, 50.0), 0.35);
        let before = view.placement(body, file, 0.35);
        let after = view.placement(body.shrink(60.0), file, 0.24);
        assert_eq!(after, before);
        view.offset = vec2(-5000.0, 5000.0);
        let edge = view.placement(body, file, 0.35);
        assert!(edge.center().x.abs() < 0.01);
        assert!((edge.top() - body.top()).abs() < 0.01);
        view.zoom_at(100.0, vec2(64.0, 65.0), 0.35);
        assert!((view.scale - MAX_SCALE).abs() < 0.01);
        view.offset = vec2(5000.0, -5000.0);
        let corner = view.placement(body, file, 0.35);
        assert!((corner.left_bottom() - body.left_bottom()).length() < 0.01);
        view.zoom_at(0.01, vec2(70.0, 70.0), 0.35);
        assert_eq!(view.placement(body, file, 0.35).center(), body.center());
        assert_eq!(view.placement(body, file, 0.2).size(), file * 0.2);
    }
}
