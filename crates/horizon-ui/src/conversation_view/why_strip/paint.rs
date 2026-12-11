//! Painting and pointer/keyboard helpers for the why strip and sheet.

use std::sync::Arc;

use egui::{
    Color32, CornerRadius, CursorIcon, PointerButton, Pos2, Rect, Role, Sense, Shadow, Stroke, StrokeKind, Ui,
    WidgetInfo, pos2, vec2,
};
#[cfg(test)]
use horizon_conversation::BlockId;

use crate::theme::{self, ResolvedTheme};

use super::super::style;
use super::super::{exact_clicked, exact_hovered};
use super::layout::{SheetLayoutCache, StripLayoutCache};
use super::{
    EDGE_BAR_WIDTH, LABEL_GO_TO_MESSAGE, SHEET_HEADING_GAP, SHEET_PAD_X, SHEET_PAD_Y, SHEET_QUOTE_PAD_X,
    SHEET_QUOTE_PAD_Y, SHEET_QUOTE_RADIUS, SHEET_ROW_GAP, SHEET_ROW_PAD_X, SHEET_SECTION_GAP, STRIP_CHEVRON_BOX,
    STRIP_CHEVRON_GAP, STRIP_PAD_X, WhySheetOutcome, WhyStripPalette,
};

#[cfg(test)]
#[derive(Default)]
pub(super) struct StripPaintProbe {
    pub chevron_rect: Option<Rect>,
    pub left_text_rect: Option<Rect>,
    pub right_text_rect: Option<Rect>,
    pub left_elided: bool,
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct SheetPaintProbe {
    pub quote_box_rect: Option<Rect>,
    pub go_to_message_rect: Option<Rect>,
    pub earlier_rows: Vec<(BlockId, Rect, bool)>,
}

pub(super) struct StripPaintCtx<'a> {
    pub strip_rect: Rect,
    pub palette: &'a WhyStripPalette,
    pub zoom: f32,
    pub open: bool,
    pub hovered: bool,
    pub focused: bool,
}

pub(super) struct SheetPaintCtx<'a> {
    pub palette: &'a WhyStripPalette,
    pub zoom: f32,
    pub id_salt: u64,
    pub interactive: bool,
    pub pointer_interactive: bool,
    pub composer_has_focus: bool,
}

pub(super) fn paint_strip(
    ui: &Ui,
    cache: &StripLayoutCache,
    ctx: &StripPaintCtx<'_>,
    #[cfg(test)] probe: &mut StripPaintProbe,
) {
    let strip_rect = ctx.strip_rect;
    let zoom = ctx.zoom;
    let painter = ui.painter_at(strip_rect);
    let fill = if ctx.hovered {
        ctx.palette.strip_hover_fill
    } else {
        ctx.palette.strip_fill
    };
    painter.rect_filled(strip_rect, CornerRadius::ZERO, fill);

    let edge_w = (EDGE_BAR_WIDTH * zoom).max(2.0);
    painter.rect_filled(
        Rect::from_min_max(strip_rect.min, pos2(strip_rect.min.x + edge_w, strip_rect.max.y)),
        CornerRadius::ZERO,
        ctx.palette.edge,
    );

    paint_bottom_border(ui, strip_rect, ctx.palette.border);

    if ctx.focused {
        painter.rect_stroke(
            strip_rect.shrink(1.0),
            CornerRadius::ZERO,
            Stroke::new(1.5, theme::FG()),
            StrokeKind::Inside,
        );
    }

    let center_y = strip_rect.center().y;
    let why_x = strip_rect.min.x + edge_w + STRIP_PAD_X * zoom;
    painter.galley(
        pos2(why_x, center_y - cache.why_galley.size().y * 0.5),
        Arc::clone(&cache.why_galley),
        Color32::TRANSPARENT,
    );

    let left_x = strip_rect.min.x + cache.left_x_offset;
    let left_clip = Rect::from_min_max(
        pos2(left_x, strip_rect.min.y),
        pos2((left_x + cache.left_max_width).min(strip_rect.max.x), strip_rect.max.y),
    );
    let left_pos = pos2(left_x, center_y - cache.left_galley.size().y * 0.5);
    if left_clip.width() > 1.0 {
        painter.with_clip_rect(painter.clip_rect().intersect(left_clip)).galley(
            left_pos,
            Arc::clone(&cache.left_galley),
            Color32::TRANSPARENT,
        );
    }

    let chevron_rect = Rect::from_min_size(
        pos2(strip_rect.min.x + cache.chevron_x_offset, strip_rect.min.y),
        vec2(STRIP_CHEVRON_BOX * zoom, strip_rect.height()),
    );
    let right_end_x = chevron_rect.min.x - STRIP_CHEVRON_GAP * zoom;
    let right_drawn_rect = paint_strip_asked(&painter, cache, strip_rect, left_clip.max.x, right_end_x, center_y);

    let chevron_color = if ctx.hovered {
        ctx.palette.quote_text
    } else {
        ctx.palette.dim_label
    };
    paint_chevron(&painter, chevron_rect.center(), zoom, ctx.open, chevron_color);

    #[cfg(test)]
    {
        probe.chevron_rect = Some(chevron_rect);
        probe.left_text_rect = Some(Rect::from_min_size(
            left_pos,
            vec2(
                cache.left_galley.size().x.min(left_clip.width().max(0.0)),
                cache.left_galley.size().y,
            ),
        ));
        probe.right_text_rect = right_drawn_rect;
        probe.left_elided = cache.left_galley.elided;
    }
    #[cfg(not(test))]
    let _ = right_drawn_rect;
}

fn paint_strip_asked(
    painter: &egui::Painter,
    cache: &StripLayoutCache,
    strip_rect: Rect,
    left_end_x: f32,
    right_end_x: f32,
    center_y: f32,
) -> Option<Rect> {
    let asked_galley = cache.asked_galley.as_ref()?;
    if cache.right_max_width <= 1.0 {
        return None;
    }
    let drawn_w = asked_galley.size().x.min(cache.right_max_width);
    let right_x = (right_end_x - drawn_w).max(left_end_x);
    let right_clip = Rect::from_min_max(
        pos2(right_x, strip_rect.min.y),
        pos2(right_end_x.max(right_x), strip_rect.max.y),
    );
    if right_clip.width() <= 1.0 {
        return None;
    }
    let right_pos = pos2(right_x, center_y - asked_galley.size().y * 0.5);
    painter
        .with_clip_rect(painter.clip_rect().intersect(right_clip))
        .galley(right_pos, Arc::clone(asked_galley), Color32::TRANSPARENT);
    Some(Rect::from_min_size(
        right_pos,
        vec2(drawn_w.min(right_clip.width()), asked_galley.size().y),
    ))
}

pub(super) fn paint_bottom_border(ui: &Ui, rect: Rect, color: Color32) {
    let ppp = ui.ctx().pixels_per_point().max(1.0);
    let border_y = ((rect.max.y - 1.0) * ppp).round() / ppp;
    ui.painter_at(rect).rect_filled(
        Rect::from_min_max(pos2(rect.min.x, border_y), pos2(rect.max.x, border_y + 1.0)),
        CornerRadius::ZERO,
        color,
    );
}

pub(super) fn paint_sheet_contents(
    ui: &mut Ui,
    cache: &SheetLayoutCache,
    ctx: &SheetPaintCtx<'_>,
    outcome: &mut WhySheetOutcome,
    #[cfg(test)] probe: &mut SheetPaintProbe,
) {
    let zoom = ctx.zoom;
    let pad_x = SHEET_PAD_X * zoom;
    let pad_y = SHEET_PAD_Y * zoom;
    let heading_gap = SHEET_HEADING_GAP * zoom;
    let section_gap = SHEET_SECTION_GAP * zoom;

    let alloc_w = (cache.content_width + pad_x * 2.0).max(ui.available_width());
    let (canvas_rect, _) = ui.allocate_exact_size(vec2(alloc_w, cache.content_height), Sense::hover());
    let painter = ui.painter();
    let x = canvas_rect.min.x + pad_x;
    let mut y = canvas_rect.min.y + pad_y;

    painter.galley(pos2(x, y), Arc::clone(&cache.why_heading), Color32::TRANSPARENT);
    y += cache.why_heading.size().y + heading_gap;

    let quote_rect = Rect::from_min_size(pos2(x, y), cache.quote_box_size);
    #[cfg(test)]
    {
        probe.quote_box_rect = Some(quote_rect);
    }
    let quote_radius = CornerRadius::same(style::scale_u8(SHEET_QUOTE_RADIUS, zoom));
    painter.rect(
        quote_rect,
        quote_radius,
        ctx.palette.quote_box_fill,
        Stroke::new(1.0, ctx.palette.quote_box_border),
        StrokeKind::Inside,
    );
    painter.galley(
        pos2(
            quote_rect.min.x + SHEET_QUOTE_PAD_X * zoom,
            quote_rect.min.y + SHEET_QUOTE_PAD_Y * zoom,
        ),
        Arc::clone(&cache.quote_galley),
        Color32::TRANSPARENT,
    );
    y = quote_rect.max.y;

    if let Some(answers_galley) = &cache.answers_galley {
        y += heading_gap;
        painter.galley(pos2(x, y), Arc::clone(answers_galley), Color32::TRANSPARENT);
        y += answers_galley.size().y;
    }

    if let Some(go_galley) = &cache.go_to_message_galley
        && cache.newest_loaded
    {
        y += heading_gap;
        y = paint_go_to_message_link(
            ui,
            pos2(x, y),
            go_galley,
            cache.newest_block,
            ctx,
            outcome,
            #[cfg(test)]
            probe,
        );
    }

    if let Some(earlier_heading) = &cache.earlier_heading {
        y += section_gap;
        ui.painter()
            .galley(pos2(x, y), Arc::clone(earlier_heading), Color32::TRANSPARENT);
        y += earlier_heading.size().y + heading_gap;
        paint_earlier_rows(
            ui,
            cache,
            x,
            y,
            ctx,
            outcome,
            #[cfg(test)]
            probe,
        );
    }
}

fn paint_go_to_message_link(
    ui: &mut Ui,
    origin: Pos2,
    go_galley: &Arc<egui::Galley>,
    block: horizon_conversation::BlockId,
    ctx: &SheetPaintCtx<'_>,
    outcome: &mut WhySheetOutcome,
    #[cfg(test)] probe: &mut SheetPaintProbe,
) -> f32 {
    let go_rect = Rect::from_min_size(origin, go_galley.size());
    #[cfg(test)]
    {
        probe.go_to_message_rect = Some(go_rect);
    }
    let go_id = ui.make_persistent_id(("conv_why_go_newest", ctx.id_salt));
    let sense = if ctx.interactive {
        Sense::click()
    } else {
        Sense::hover()
    };
    let go_resp = ui.interact(go_rect, go_id, sense);
    go_resp.widget_info(|| WidgetInfo::labeled(Role::Link, ctx.interactive, LABEL_GO_TO_MESSAGE));

    let hovered = ctx.pointer_interactive && exact_hovered(&go_resp, go_rect);
    let painter = ui.painter();
    painter.galley(go_rect.min, Arc::clone(go_galley), Color32::TRANSPARENT);
    if hovered || go_resp.has_focus() {
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        painter.line_segment(
            [pos2(go_rect.min.x, go_rect.max.y), pos2(go_rect.max.x, go_rect.max.y)],
            Stroke::new(1.0, ctx.palette.accent),
        );
    }
    if is_link_activated(&go_resp, go_rect, ctx) {
        outcome.jump_to_block = Some(block);
    }
    if go_resp.has_focus() {
        outcome.sheet_has_focus = true;
    }
    go_rect.max.y
}

fn paint_earlier_rows(
    ui: &mut Ui,
    cache: &SheetLayoutCache,
    x: f32,
    mut y: f32,
    ctx: &SheetPaintCtx<'_>,
    outcome: &mut WhySheetOutcome,
    #[cfg(test)] probe: &mut SheetPaintProbe,
) {
    let row_pad_x = SHEET_ROW_PAD_X * ctx.zoom;
    let row_gap = SHEET_ROW_GAP * ctx.zoom;
    let row_radius = CornerRadius::same(style::scale_u8(6.0, ctx.zoom));

    for (idx, row) in cache.earlier_rows.iter().enumerate() {
        if idx > 0 {
            y += row_gap;
        }
        let row_rect = Rect::from_min_size(pos2(x, y), vec2(cache.content_width, row.row_height));
        #[cfg(test)]
        probe.earlier_rows.push((row.block, row_rect, row.loaded));

        let text_pos = pos2(
            row_rect.min.x + row_pad_x,
            row_rect.center().y - row.text_galley.size().y * 0.5,
        );
        if !row.loaded {
            // NotLoaded: plain non-link text, no hover cursor, does nothing on click.
            ui.painter()
                .galley(text_pos, Arc::clone(&row.text_galley), Color32::TRANSPARENT);
            y = row_rect.max.y;
            continue;
        }

        let row_id = ui.make_persistent_id(("conv_why_earlier", ctx.id_salt, idx));
        let sense = if ctx.interactive {
            Sense::click()
        } else {
            Sense::hover()
        };
        let row_resp = ui.interact(row_rect, row_id, sense);
        row_resp.widget_info(|| WidgetInfo::labeled(Role::Link, ctx.interactive, row.text_galley.text()));

        let hovered = ctx.pointer_interactive && exact_hovered(&row_resp, row_rect);
        let painter = ui.painter();
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            painter.rect_filled(row_rect, row_radius, theme::alpha(theme::PANEL_BG_ALT(), 160));
        }
        if row_resp.has_focus() {
            painter.rect_stroke(row_rect, row_radius, Stroke::new(1.5, theme::FG()), StrokeKind::Inside);
            outcome.sheet_has_focus = true;
        }
        painter.galley(text_pos, Arc::clone(&row.text_galley), Color32::TRANSPARENT);
        if let Some(jump_galley) = &row.jump_galley {
            let jump_pos = pos2(
                row_rect.max.x - row_pad_x - jump_galley.size().x,
                row_rect.center().y - jump_galley.size().y * 0.5,
            );
            painter.galley(jump_pos, Arc::clone(jump_galley), Color32::TRANSPARENT);
            if hovered {
                let u_y = jump_pos.y + jump_galley.size().y;
                painter.line_segment(
                    [pos2(jump_pos.x, u_y), pos2(jump_pos.x + jump_galley.size().x, u_y)],
                    Stroke::new(1.0, ctx.palette.accent),
                );
            }
        }
        if is_link_activated(&row_resp, row_rect, ctx) {
            outcome.jump_to_block = Some(row.block);
        }
        y = row_rect.max.y;
    }
}

fn is_link_activated(response: &egui::Response, rect: Rect, ctx: &SheetPaintCtx<'_>) -> bool {
    let pointer_click =
        ctx.pointer_interactive && exact_clicked(response, rect) && response.interact_pointer_pos().is_some();
    let kbd_click = ctx.interactive
        && !ctx.composer_has_focus
        && response.has_focus()
        && response.clicked()
        && response.interact_pointer_pos().is_none();
    pointer_click || kbd_click
}

fn paint_chevron(painter: &egui::Painter, center: Pos2, zoom: f32, open: bool, color: Color32) {
    let half_w = 4.0 * zoom;
    let half_h = 2.2 * zoom;
    let stroke = Stroke::new((1.5 * zoom).max(1.0), color);
    let (left, tip, right) = if open {
        (
            pos2(center.x - half_w, center.y + half_h),
            pos2(center.x, center.y - half_h),
            pos2(center.x + half_w, center.y + half_h),
        )
    } else {
        (
            pos2(center.x - half_w, center.y - half_h),
            pos2(center.x, center.y + half_h),
            pos2(center.x + half_w, center.y - half_h),
        )
    };
    painter.line_segment([left, tip], stroke);
    painter.line_segment([tip, right], stroke);
}

pub(super) fn paint_sheet_shadow(ui: &Ui, sheet_rect: Rect, body_rect: Rect, resolved_theme: ResolvedTheme) {
    let alpha = match resolved_theme {
        ResolvedTheme::Dark => 118,
        ResolvedTheme::Light => 24,
    };
    let shadow = Shadow {
        offset: [0, 6],
        blur: 22,
        spread: 0,
        color: Color32::from_black_alpha(alpha),
    };
    let shadow_clip = Rect::from_min_max(
        pos2(sheet_rect.min.x, sheet_rect.max.y),
        pos2(sheet_rect.max.x, (sheet_rect.max.y + 32.0).min(body_rect.max.y)),
    );
    if shadow_clip.height() > 0.5 && shadow_clip.width() > 0.5 {
        ui.painter()
            .with_clip_rect(ui.clip_rect().intersect(shadow_clip))
            .add(shadow.as_shape(sheet_rect, CornerRadius::ZERO));
    }
}

pub(super) fn consume_escape_key(ctx: &egui::Context) -> bool {
    ctx.input_mut(|input| {
        let pressed = input.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
        if pressed {
            input.events.retain(|event| {
                !matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::Escape,
                        modifiers,
                        ..
                    } if modifiers.is_none()
                )
            });
        }
        pressed
    })
}

pub(super) fn primary_button_local_pos(ui: &Ui, pressed: bool) -> Option<Pos2> {
    let from_global = ui.ctx().layer_transform_from_global(ui.layer_id());
    ui.input(|input| {
        input.events.iter().find_map(|event| match event {
            egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: ev_pressed,
                ..
            } if *ev_pressed == pressed => Some(from_global.map_or(*pos, |transform| transform * *pos)),
            _ => None,
        })
    })
}

pub(super) fn primary_press_local_pos(ui: &Ui) -> Option<Pos2> {
    primary_button_local_pos(ui, true)
}

pub(super) fn primary_release_local_pos(ui: &Ui) -> Option<Pos2> {
    primary_button_local_pos(ui, false)
}

pub(super) fn pointer_targets_rect(ui: &Ui, rect: Rect) -> bool {
    let panel_layer = ui.layer_id();
    let ctx = ui.ctx();
    let from_global = ctx.layer_transform_from_global(panel_layer);
    let to_local = |pos: Pos2| from_global.map_or(pos, |transform| transform * pos);
    let (pointer_pos, pointer_active, press_origin) = ctx.input(|input| {
        (
            input.pointer.interact_pos().or_else(|| input.pointer.hover_pos()),
            input.pointer.any_down() || input.pointer.any_released(),
            input.pointer.press_origin(),
        )
    });
    let in_rect = |global: Pos2| ctx.layer_id_at(global) == Some(panel_layer) && rect.contains(to_local(global));
    let currently_in = pointer_pos.is_some_and(in_rect);
    let drag_from_inside = pointer_active && press_origin.is_some_and(in_rect);
    let drag_from_outside = pointer_active && press_origin.is_some_and(|origin| !rect.contains(to_local(origin)));
    (currently_in && !drag_from_outside) || drag_from_inside
}
