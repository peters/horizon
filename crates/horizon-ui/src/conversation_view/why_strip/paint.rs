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
#[cfg(test)]
use super::plan::PlanSheetPaintProbe;
use super::plan::{
    CachedStripLaneRight, PlanPalette, SHEET_COL_GAP, STRIP_RIGHT_ITEM_GAP, STRIP_WORD_TEXT_GAP, TICK_RADIUS,
    paint_plan_section,
};
#[cfg(test)]
use super::started_with::StartedWithPaintProbe;
use super::started_with::paint_started_with_section;
use super::{
    EDGE_BAR_WIDTH, LABEL_GO_TO_MESSAGE, SHEET_HEADING_GAP, SHEET_PAD_X, SHEET_PAD_Y, SHEET_QUOTE_PAD_X,
    SHEET_QUOTE_PAD_Y, SHEET_QUOTE_RADIUS, SHEET_ROW_GAP, SHEET_ROW_PAD_X, SHEET_SECTION_GAP, STRIP_CHEVRON_BOX,
    STRIP_CHEVRON_GAP, STRIP_PAD_X, WhySheetOutcome, WhyStripPalette,
};

#[cfg(test)]
#[derive(Default)]
pub struct StripLanePaintProbe {
    pub tick_rects: Vec<(Rect, Color32)>,
    pub count_rect: Option<Rect>,
    pub count_text: Option<String>,
    pub word_rect: Option<Rect>,
    pub word_text: Option<String>,
    pub word_color: Option<Color32>,
    pub text_rect: Option<Rect>,
    pub text_value: Option<String>,
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct StripPaintProbe {
    pub chevron_rect: Option<Rect>,
    pub left_text_rect: Option<Rect>,
    pub right_text_rect: Option<Rect>,
    pub left_elided: bool,
    pub lane: StripLanePaintProbe,
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct SheetPaintProbe {
    pub started_with: StartedWithPaintProbe,
    pub quote_box_rect: Option<Rect>,
    pub go_to_message_rect: Option<Rect>,
    pub earlier_heading_shown: bool,
    pub earlier_rows: Vec<(BlockId, Rect, bool)>,
    pub plan: PlanSheetPaintProbe,
    pub two_columns: bool,
    pub content_height: f32,
    pub needs_scroll: bool,
}

pub(super) struct StripPaintCtx<'a> {
    pub strip_rect: Rect,
    pub palette: &'a WhyStripPalette,
    pub plan_palette: PlanPalette,
    pub zoom: f32,
    pub open: bool,
    pub hovered: bool,
    pub focused: bool,
}

pub(super) struct SheetPaintCtx<'a> {
    pub palette: &'a WhyStripPalette,
    pub plan_palette: PlanPalette,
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
    let edge_w = paint_strip_chrome(ui, &painter, ctx);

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
    let bounds = StripRightBounds {
        left_end_x: left_clip.max.x,
        right_end_x: chevron_rect.min.x - STRIP_CHEVRON_GAP * zoom,
        center_y,
    };
    #[cfg(test)]
    {
        probe.lane = StripLanePaintProbe::default();
    }
    let right_drawn_rect = if let Some(lane_right) = &cache.lane_right {
        paint_strip_lane_right(
            &painter,
            lane_right,
            ctx,
            bounds,
            #[cfg(test)]
            &mut probe.lane,
        )
    } else {
        paint_strip_asked(&painter, cache, strip_rect, bounds)
    };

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

fn paint_strip_chrome(ui: &Ui, painter: &egui::Painter, ctx: &StripPaintCtx<'_>) -> f32 {
    let strip_rect = ctx.strip_rect;
    let fill = if ctx.hovered {
        ctx.palette.strip_hover_fill
    } else {
        ctx.palette.strip_fill
    };
    painter.rect_filled(strip_rect, CornerRadius::ZERO, fill);

    let edge_w = (EDGE_BAR_WIDTH * ctx.zoom).max(2.0);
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
    edge_w
}

#[derive(Clone, Copy)]
struct StripRightBounds {
    left_end_x: f32,
    right_end_x: f32,
    center_y: f32,
}

fn paint_strip_asked(
    painter: &egui::Painter,
    cache: &StripLayoutCache,
    strip_rect: Rect,
    bounds: StripRightBounds,
) -> Option<Rect> {
    let asked_galley = cache.asked_galley.as_ref()?;
    if cache.right_max_width <= 1.0 {
        return None;
    }
    let drawn_w = asked_galley.size().x.min(cache.right_max_width);
    let right_x = (bounds.right_end_x - drawn_w).max(bounds.left_end_x);
    let right_clip = Rect::from_min_max(
        pos2(right_x, strip_rect.min.y),
        pos2(bounds.right_end_x.max(right_x), strip_rect.max.y),
    );
    if right_clip.width() <= 1.0 {
        return None;
    }
    let right_pos = pos2(right_x, bounds.center_y - asked_galley.size().y * 0.5);
    painter
        .with_clip_rect(painter.clip_rect().intersect(right_clip))
        .galley(right_pos, Arc::clone(asked_galley), Color32::TRANSPARENT);
    Some(Rect::from_min_size(
        right_pos,
        vec2(drawn_w.min(right_clip.width()), asked_galley.size().y),
    ))
}

fn paint_strip_lane_right(
    painter: &egui::Painter,
    right: &CachedStripLaneRight,
    ctx: &StripPaintCtx<'_>,
    bounds: StripRightBounds,
    #[cfg(test)] probe: &mut StripLanePaintProbe,
) -> Option<Rect> {
    if right.total_width <= 0.5 || bounds.right_end_x <= bounds.left_end_x + 1.0 {
        return None;
    }

    let zoom = ctx.zoom;
    let item_gap = STRIP_RIGHT_ITEM_GAP * zoom;
    let word_text_gap = STRIP_WORD_TEXT_GAP * zoom;
    let start_x = (bounds.right_end_x - right.total_width).max(bounds.left_end_x);
    let right_clip = Rect::from_min_max(
        pos2(start_x, ctx.strip_rect.min.y),
        pos2(bounds.right_end_x.max(start_x), ctx.strip_rect.max.y),
    );
    if right_clip.width() <= 1.0 {
        return None;
    }

    let clipped = painter.with_clip_rect(painter.clip_rect().intersect(right_clip));
    let mut cursor_x = start_x;
    let mut had_prev = false;

    if let Some(geom) = right.ticks_geom {
        paint_strip_ticks(
            &clipped,
            &right.tick_marks,
            geom,
            pos2(cursor_x, bounds.center_y),
            zoom,
            &ctx.plan_palette,
            #[cfg(test)]
            probe,
        );
        cursor_x += geom.total_width;
        had_prev = true;
    }

    if let Some(count) = &right.count_galley {
        if had_prev {
            cursor_x += item_gap;
        }
        let pos = pos2(cursor_x, bounds.center_y - count.size().y * 0.5);
        clipped.galley(pos, Arc::clone(count), Color32::TRANSPARENT);
        #[cfg(test)]
        {
            probe.count_rect = Some(Rect::from_min_size(pos, count.size()));
            probe.count_text = Some(count.text().to_owned());
        }
        cursor_x += count.size().x;
        had_prev = true;
    }

    if let Some(word) = &right.word_galley {
        if had_prev {
            cursor_x += item_gap;
        }
        let pos = pos2(cursor_x, bounds.center_y - word.size().y * 0.5);
        clipped.galley(pos, Arc::clone(word), Color32::TRANSPARENT);
        #[cfg(test)]
        {
            probe.word_rect = Some(Rect::from_min_size(pos, word.size()));
            probe.word_text = Some(word.text().to_owned());
            probe.word_color = right.word_color;
        }
        cursor_x += word.size().x;
        had_prev = true;
    }

    if let Some(text) = &right.text_galley {
        if had_prev {
            cursor_x += word_text_gap;
        }
        let pos = pos2(cursor_x, bounds.center_y - text.size().y * 0.5);
        clipped.galley(pos, Arc::clone(text), Color32::TRANSPARENT);
        #[cfg(test)]
        {
            let avail_w = (bounds.right_end_x - cursor_x).max(0.0);
            probe.text_rect = Some(Rect::from_min_size(
                pos,
                vec2(text.size().x.min(avail_w), text.size().y),
            ));
            probe.text_value = Some(text.text().to_owned());
        }
    }

    Some(Rect::from_min_max(
        pos2(start_x, ctx.strip_rect.min.y),
        pos2(bounds.right_end_x, ctx.strip_rect.max.y),
    ))
}

fn paint_strip_ticks(
    painter: &egui::Painter,
    marks: &[Option<horizon_conversation::LaneMark>],
    geom: super::plan::TicksGeometry,
    left_center: Pos2,
    zoom: f32,
    plan_palette: &PlanPalette,
    #[cfg(test)] probe: &mut StripLanePaintProbe,
) {
    let radius = CornerRadius::same(style::scale_u8(TICK_RADIUS, zoom));
    let top_y = left_center.y - geom.seg_height * 0.5;
    for (idx, mark) in marks.iter().enumerate() {
        let idx_f = u16::try_from(idx).map_or(f32::from(u16::MAX), f32::from);
        let seg_x = left_center.x + idx_f * (geom.seg_width + geom.gap);
        let seg_rect = Rect::from_min_size(pos2(seg_x, top_y), vec2(geom.seg_width, geom.seg_height));
        let color = plan_palette.tick_color(*mark);
        painter.rect_filled(seg_rect, radius, color);
        #[cfg(test)]
        probe.tick_rects.push((seg_rect, color));
    }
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
    let x = canvas_rect.min.x + pad_x;
    let mut y = canvas_rect.min.y + pad_y;
    if let Some(started_with) = &cache.started_with_section {
        y = paint_started_with_section(
            ui,
            started_with,
            pos2(x, y),
            cache.why_col_width,
            ctx,
            outcome,
            #[cfg(test)]
            &mut probe.started_with,
        );
        y += section_gap;
    }
    y = paint_sheet_why_section(
        ui,
        cache,
        pos2(x, y),
        ctx,
        outcome,
        #[cfg(test)]
        probe,
    );

    #[cfg(test)]
    {
        probe.two_columns = cache.two_columns;
        probe.content_height = cache.content_height;
    }

    if !cache.two_columns
        && let Some(plan) = &cache.plan_section
    {
        y += section_gap;
        y = paint_plan_section(
            ui.painter(),
            plan,
            pos2(x, y),
            zoom,
            &ctx.plan_palette,
            #[cfg(test)]
            &mut probe.plan,
        );
    }

    if let Some(earlier_heading) = &cache.earlier_heading {
        #[cfg(test)]
        {
            probe.earlier_heading_shown = true;
        }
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

    if cache.two_columns
        && let Some(plan) = &cache.plan_section
    {
        let plan_x = x + cache.why_col_width + SHEET_COL_GAP * zoom;
        let _ = paint_plan_section(
            ui.painter(),
            plan,
            pos2(plan_x, canvas_rect.min.y + pad_y),
            zoom,
            &ctx.plan_palette,
            #[cfg(test)]
            &mut probe.plan,
        );
    }
}

fn paint_sheet_why_section(
    ui: &mut Ui,
    cache: &SheetLayoutCache,
    origin: Pos2,
    ctx: &SheetPaintCtx<'_>,
    outcome: &mut WhySheetOutcome,
    #[cfg(test)] probe: &mut SheetPaintProbe,
) -> f32 {
    let zoom = ctx.zoom;
    let heading_gap = SHEET_HEADING_GAP * zoom;
    let painter = ui.painter();
    let x = origin.x;
    let mut y = origin.y;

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
    y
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
        let row_rect = Rect::from_min_size(pos2(x, y), vec2(cache.why_col_width, row.row_height));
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

pub(super) fn is_link_activated(response: &egui::Response, rect: Rect, ctx: &SheetPaintCtx<'_>) -> bool {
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
