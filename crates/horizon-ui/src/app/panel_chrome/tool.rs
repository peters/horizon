//! Shared painter and vector glyphs for plain "glyph plus word" tools in a panel head.

use std::sync::Arc;

use egui::{Align2, Color32, CornerRadius, FontId, Galley, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, pos2};

use crate::text::single_line_job;
use crate::theme;

/// Standard interactive tool height in canvas points (matches Cast).
pub(in crate::app) const TOOL_HEIGHT: f32 = 28.0;
/// Standard head tool glyph size in canvas points.
pub(in crate::app) const TOOL_GLYPH_SIZE: f32 = 14.0;
/// Standard head tool glyph stroke width in canvas points.
pub(in crate::app) const TOOL_GLYPH_STROKE: f32 = 1.5;
/// Horizontal padding inside an interactive head tool when showing glyph + word.
pub(in crate::app) const TOOL_PAD_X: f32 = 8.0;
/// Horizontal padding inside a passive (non-button) head indicator.
pub(in crate::app) const TOOL_PASSIVE_PAD_X: f32 = 4.0;
/// Gap between a head tool glyph and its word.
pub(in crate::app) const TOOL_ICON_LABEL_GAP: f32 = 6.0;
/// Label font size for head tools (Inter 12.5).
pub(in crate::app) const TOOL_FONT_SIZE: f32 = 12.5;
/// Corner radius for interactive tool hover fills.
pub(in crate::app) const TOOL_HOVER_RADIUS: f32 = 6.0;
/// Width of a passive (non-button) head indicator in glyph-only mode.
pub(in crate::app) const TOOL_PASSIVE_COMPACT_WIDTH: f32 = TOOL_GLYPH_SIZE + TOOL_PASSIVE_PAD_X * 2.0;

const MIN_HEAD_WORD_CONTRAST: f32 = 4.5;

/// Visual parameters for painting a plain head tool (glyph plus optional word).
#[derive(Clone, Copy, Debug)]
pub(in crate::app) struct HeadToolStyle {
    pub scale: f32,
    pub pad_x: f32,
    pub show_word: bool,
    pub bg_fill: Option<Color32>,
    pub focused: bool,
    pub glyph_color: Color32,
    pub word_color: Color32,
}

/// Standard hover background fill for an interactive panel head tool.
#[must_use]
pub(in crate::app) fn head_tool_hover_fill() -> Color32 {
    theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.08)
}

/// Paints the shared backdrop and keyboard-focus frame for a panel head tool.
///
/// At rest (`bg_fill.is_none() && !focused`) this draws nothing.
pub(in crate::app) fn paint_head_tool_chrome(
    painter: &Painter,
    rect: Rect,
    scale: f32,
    bg_fill: Option<Color32>,
    focused: bool,
) {
    let radius = TOOL_HOVER_RADIUS * scale;
    if let Some(fill) = bg_fill {
        painter.rect_filled(rect, radius, fill);
    }
    if focused {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.5 * scale, theme::ACCENT()),
            StrokeKind::Inside,
        );
    }
}

/// Computes the canvas-point width of a head tool with or without its word.
#[must_use]
pub(in crate::app) fn head_tool_width(
    word_width: f32,
    pad_x: f32,
    show_word: bool,
    compact_width: f32,
    boost: f32,
) -> f32 {
    if show_word {
        (pad_x * 2.0 + TOOL_GLYPH_SIZE + TOOL_ICON_LABEL_GAP) * boost + word_width
    } else {
        compact_width
    }
}

/// Returns `semantic` when it meets WCAG AA (4.5:1) on `PANEL_BG_ALT`, or
/// falls back to `FG_SOFT` otherwise.
#[must_use]
pub(in crate::app) fn head_tool_word_color(semantic: Color32) -> Color32 {
    if theme::contrast_ratio(semantic, theme::PANEL_BG_ALT()) >= MIN_HEAD_WORD_CONTRAST {
        semantic
    } else {
        theme::FG_SOFT()
    }
}

/// Computes the glyph rectangle and word start x-coordinate for a head tool.
#[must_use]
pub(in crate::app) fn head_tool_glyph_rect(rect: Rect, style: HeadToolStyle) -> Rect {
    let glyph_size = TOOL_GLYPH_SIZE * style.scale;
    if style.show_word {
        Rect::from_center_size(
            pos2(
                rect.min.x + (style.pad_x + TOOL_GLYPH_SIZE * 0.5) * style.scale,
                rect.center().y,
            ),
            Vec2::splat(glyph_size),
        )
    } else {
        Rect::from_center_size(rect.center(), Vec2::splat(glyph_size))
    }
}

/// Paints a plain head tool (optional hover fill, 14 px glyph, optional word)
/// using a simple unclipped text draw. Used by Cast and static-word tools.
pub(in crate::app) fn paint_head_tool(
    painter: &Painter,
    rect: Rect,
    style: HeadToolStyle,
    word: Option<&str>,
    paint_glyph: impl FnOnce(&Painter, Rect, Color32),
) {
    paint_head_tool_chrome(painter, rect, style.scale, style.bg_fill, style.focused);
    let glyph_rect = head_tool_glyph_rect(rect, style);
    paint_glyph(painter, glyph_rect, style.glyph_color);
    if style.show_word
        && let Some(text) = word
    {
        painter.text(
            pos2(glyph_rect.max.x + TOOL_ICON_LABEL_GAP * style.scale, rect.center().y),
            Align2::LEFT_CENTER,
            text,
            FontId::proportional(TOOL_FONT_SIZE * style.scale),
            style.word_color,
        );
    }
}

/// Paints a plain head tool whose word is truncated with an ellipsis to stay
/// inside `rect` (accounting for `style.pad_x`).
pub(in crate::app) fn paint_head_tool_truncated(
    painter: &Painter,
    rect: Rect,
    style: HeadToolStyle,
    word: Option<&str>,
    paint_glyph: impl FnOnce(&Painter, Rect, Color32),
) {
    paint_head_tool_chrome(painter, rect, style.scale, style.bg_fill, style.focused);
    let glyph_rect = head_tool_glyph_rect(rect, style);
    paint_glyph(painter, glyph_rect, style.glyph_color);
    if style.show_word
        && let Some(text) = word
    {
        let text_x = glyph_rect.max.x + TOOL_ICON_LABEL_GAP * style.scale;
        let max_w = (rect.max.x - style.pad_x * style.scale - text_x).max(0.0);
        let mut job = single_line_job(max_w);
        job.append(
            text,
            0.0,
            egui::TextFormat::simple(FontId::proportional(TOOL_FONT_SIZE * style.scale), style.word_color),
        );
        let galley = painter.layout_job(job);
        painter.galley(
            pos2(text_x, rect.center().y - galley.size().y * 0.5),
            galley,
            Color32::TRANSPARENT,
        );
    }
}

/// Paints a plain head tool using a pre-laid-out `Arc<Galley>` for the word.
pub(in crate::app) fn paint_head_tool_galley(
    painter: &Painter,
    rect: Rect,
    style: HeadToolStyle,
    galley: Option<Arc<Galley>>,
    paint_glyph: impl FnOnce(&Painter, Rect, Color32),
) {
    paint_head_tool_chrome(painter, rect, style.scale, style.bg_fill, style.focused);
    let glyph_rect = head_tool_glyph_rect(rect, style);
    paint_glyph(painter, glyph_rect, style.glyph_color);
    if style.show_word
        && let Some(galley) = galley
    {
        let text_x = glyph_rect.max.x + TOOL_ICON_LABEL_GAP * style.scale;
        painter.galley(
            pos2(text_x, rect.center().y - galley.size().y * 0.5),
            galley,
            Color32::TRANSPARENT,
        );
    }
}

/// Paints a 14 px display/device glyph with 1.5 px stroke for mirror origin.
pub(in crate::app) fn paint_device_glyph(painter: &Painter, rect: Rect, color: Color32) {
    let scale = rect.width() / TOOL_GLYPH_SIZE;
    let pt = |x: f32, y: f32| rect.min + Vec2::new(x, y) * scale;
    let stroke = Stroke::new(TOOL_GLYPH_STROKE * scale, color);
    let screen = Rect::from_min_max(pt(1.5, 2.0), pt(12.5, 9.5));
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped positive corner radius fits in u8"
    )]
    let radius = (1.5 * scale).round().clamp(1.0, 4.0) as u8;
    painter.rect_stroke(screen, CornerRadius::same(radius), stroke, StrokeKind::Middle);
    painter.line_segment([pt(7.0, 9.5), pt(7.0, 12.0)], stroke);
    painter.line_segment([pt(4.2, 12.0), pt(9.8, 12.0)], stroke);
}

/// Paints four corner brackets (matching `#i-fit` in the design source) with 1.5 px stroke.
pub(in crate::app) fn paint_fit_glyph(painter: &Painter, rect: Rect, color: Color32) {
    let scale = rect.width() / 24.0;
    let pt = |x: f32, y: f32| rect.min + Vec2::new(x, y) * scale;
    let stroke = Stroke::new(TOOL_GLYPH_STROKE * (rect.width() / TOOL_GLYPH_SIZE), color);
    let corners: [[Pos2; 4]; 4] = [
        [pt(8.0, 3.0), pt(4.2, 3.0), pt(3.0, 4.2), pt(3.0, 8.0)],
        [pt(16.0, 3.0), pt(19.8, 3.0), pt(21.0, 4.2), pt(21.0, 8.0)],
        [pt(3.0, 16.0), pt(3.0, 19.8), pt(4.2, 21.0), pt(8.0, 21.0)],
        [pt(21.0, 16.0), pt(21.0, 19.8), pt(19.8, 21.0), pt(16.0, 21.0)],
    ];
    for corner in corners {
        painter.add(Shape::line(corner.to_vec(), stroke));
    }
}

/// Paints a directional link arrow (`points_left` for driven-by, right for driving).
pub(in crate::app) fn paint_link_glyph(painter: &Painter, rect: Rect, points_left: bool, color: Color32) {
    let scale = rect.width() / TOOL_GLYPH_SIZE;
    let pt = |x: f32, y: f32| rect.min + Vec2::new(x, y) * scale;
    let stroke = Stroke::new(TOOL_GLYPH_STROKE * scale, color);
    painter.line_segment([pt(2.5, 7.0), pt(11.5, 7.0)], stroke);
    let head = if points_left {
        vec![pt(6.0, 3.5), pt(2.5, 7.0), pt(6.0, 10.5)]
    } else {
        vec![pt(8.0, 3.5), pt(11.5, 7.0), pt(8.0, 10.5)]
    };
    painter.add(Shape::line(head, stroke));
}

/// Paints three horizontal dots (matching `#i-more` in the design source) inside a 14 px glyph rect.
pub(in crate::app) fn paint_more_glyph(painter: &Painter, rect: Rect, color: Color32) {
    let scale = rect.width() / TOOL_GLYPH_SIZE;
    let pt = |x: f32, y: f32| rect.min + Vec2::new(x, y) * scale;
    let radius = 1.2 * scale;
    for x in [2.9_f32, 7.0, 11.1] {
        painter.circle_filled(pt(x, 7.0), radius, color);
    }
}

/// Paints an upload arrow-in-tray glyph while sending, or a checkmark when done.
pub(in crate::app) fn paint_upload_glyph(painter: &Painter, rect: Rect, done: bool, color: Color32) {
    let scale = rect.width() / TOOL_GLYPH_SIZE;
    let pt = |x: f32, y: f32| rect.min + Vec2::new(x, y) * scale;
    let stroke = Stroke::new(TOOL_GLYPH_STROKE * scale, color);
    if done {
        painter.add(Shape::line(vec![pt(2.8, 7.4), pt(5.8, 10.4), pt(11.2, 3.8)], stroke));
    } else {
        painter.line_segment([pt(7.0, 9.2), pt(7.0, 2.5)], stroke);
        painter.add(Shape::line(vec![pt(4.0, 5.5), pt(7.0, 2.5), pt(10.0, 5.5)], stroke));
        painter.add(Shape::line(
            vec![pt(2.2, 9.4), pt(2.2, 11.6), pt(11.8, 11.6), pt(11.8, 9.4)],
            stroke,
        ));
    }
}

/// Paints a 14 px magnifier glyph with 1.5 px stroke for the panel head Find tool.
pub(in crate::app) fn paint_find_glyph(painter: &Painter, rect: Rect, color: Color32) {
    let scale = rect.width() / TOOL_GLYPH_SIZE;
    let pt = |x: f32, y: f32| rect.min + Vec2::new(x, y) * scale;
    let stroke = Stroke::new(TOOL_GLYPH_STROKE * scale, color);
    painter.circle_stroke(pt(6.1, 6.1), 4.0 * scale, stroke);
    painter.line_segment([pt(9.0, 9.0), pt(12.2, 12.2)], stroke);
}

/// Outcome of rendering the panel head Find tool button.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::app) struct FindToolOutcome {
    pub clicked: bool,
    pub has_focus: bool,
}

/// Renders the row-2 Find tool button using the shared head-tool chrome.
pub(in crate::app) fn show_find_tool(
    ui: &mut egui::Ui,
    panel_id: horizon_core::PanelId,
    rect: Rect,
    bar_open: bool,
    boost: f32,
    interactive: bool,
) -> FindToolOutcome {
    let button_id = ui.make_persistent_id(("panel_find_tool", panel_id.0));
    let response = ui.interact(
        rect,
        button_id,
        if interactive {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, interactive, "Find in conversation"));
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_expanded(bar_open));

    let has_focus = interactive && response.has_focus();
    let hovered = interactive && response.hovered();
    let bg_fill = hovered.then(head_tool_hover_fill);
    let glyph_color = if bar_open || hovered || has_focus {
        head_tool_word_color(theme::FG())
    } else {
        head_tool_word_color(theme::FG_SOFT())
    };
    let style = HeadToolStyle {
        scale: boost,
        pad_x: 0.0,
        show_word: false,
        bg_fill,
        focused: has_focus || bar_open,
        glyph_color,
        word_color: glyph_color,
    };
    let painter = ui.painter_at(rect);
    paint_head_tool_chrome(&painter, rect, style.scale, style.bg_fill, style.focused);
    let glyph_rect = head_tool_glyph_rect(rect, style);
    paint_find_glyph(&painter, glyph_rect, style.glyph_color);

    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        let _ = response.clone().on_hover_text("Find in conversation");
    }

    FindToolOutcome {
        clicked: interactive && response.clicked(),
        has_focus,
    }
}

#[cfg(test)]
mod tests {
    use egui::{Context, Rect, Shape, Vec2, pos2};

    use crate::test_egui::{DiscardTextures, with_theme};
    use crate::theme::{self, ResolvedTheme};

    use super::{head_tool_hover_fill, head_tool_word_color, paint_head_tool_chrome};

    fn chrome_shapes(bg_fill: Option<egui::Color32>, focused: bool) -> Vec<Shape> {
        let ctx = Context::default();
        let rect = Rect::from_min_size(pos2(10.0, 10.0), Vec2::new(72.0, 28.0));
        let output = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                paint_head_tool_chrome(ui.painter(), rect, 1.0, bg_fill, focused);
            })
            .discard_textures();
        output.shapes.into_iter().map(|clipped| clipped.shape).collect()
    }

    #[test]
    fn head_tool_chrome_draws_nothing_at_rest_fill_on_hover_and_stroke_on_focus() {
        let _guard = with_theme(ResolvedTheme::Dark);
        assert!(chrome_shapes(None, false).is_empty(), "rest state must have no frame");

        let hover = chrome_shapes(Some(head_tool_hover_fill()), false);
        assert_eq!(hover.len(), 1);
        assert!(
            matches!(hover[0], Shape::Rect(ref r) if r.fill == head_tool_hover_fill() && r.stroke.width == 0.0),
            "hover state must draw fill only, got {hover:?}"
        );

        let focused = chrome_shapes(None, true);
        assert_eq!(focused.len(), 1);
        assert!(
            matches!(focused[0], Shape::Rect(ref r) if r.fill == egui::Color32::TRANSPARENT && r.stroke.color == theme::ACCENT() && r.stroke.width > 0.0),
            "focused state must draw accent focus frame only, got {focused:?}"
        );
    }

    #[test]
    fn colored_head_words_meet_wcag_aa_contrast_in_both_themes() {
        for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
            let _guard = with_theme(resolved);
            let bg = theme::PANEL_BG_ALT();
            for (name, semantic) in [
                ("origin", theme::FG_SOFT()),
                ("fit_active", theme::ACCENT()),
                ("linked", theme::PALETTE_CYAN()),
                ("upload_sending", theme::ACCENT()),
                ("upload_done", theme::PALETTE_GREEN()),
            ] {
                let word_color = head_tool_word_color(semantic);
                let ratio = theme::contrast_ratio(word_color, bg);
                assert!(
                    ratio >= 4.5,
                    "{name} word contrast in {resolved:?} must be >= 4.5:1, got {ratio:.2}"
                );
            }
        }
    }

    #[test]
    fn linked_uses_cyan_in_both_themes_and_done_upload_falls_back_in_light() {
        {
            let _guard = with_theme(ResolvedTheme::Dark);
            assert_eq!(head_tool_word_color(theme::PALETTE_CYAN()), theme::PALETTE_CYAN());
            assert_eq!(head_tool_word_color(theme::ACCENT()), theme::ACCENT());
            assert_eq!(head_tool_word_color(theme::PALETTE_GREEN()), theme::PALETTE_GREEN());
        }
        {
            let _guard = with_theme(ResolvedTheme::Light);
            assert_eq!(head_tool_word_color(theme::PALETTE_CYAN()), theme::PALETTE_CYAN());
            assert_eq!(head_tool_word_color(theme::ACCENT()), theme::ACCENT());
            // PALETTE_GREEN is 3.91:1 on light PANEL_BG_ALT, so word falls back to FG_SOFT.
            assert_eq!(head_tool_word_color(theme::PALETTE_GREEN()), theme::FG_SOFT());
        }
    }
}
