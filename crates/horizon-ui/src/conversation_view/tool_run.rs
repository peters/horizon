//! Collapsible tool run summary pill and expanded call list renderer.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use egui::{CursorIcon, FontId, Frame, Margin, Rect, Sense, Stroke, Ui, Vec2, pos2};
use horizon_conversation::{ToolCall, is_background_notice_failure, is_background_notice_tool_call};

use crate::theme;
use crate::typeface::{self, Weight};

use super::blocks::BlockRenderCtx;
use super::cache::{
    LayoutInputs, LayoutKeyParams, TAG_TOOL_COUNT, TAG_TOOL_ROW_NAME, hash_tagged_str, hash_tagged_u64,
    weight_style_bits,
};
use super::find::{HorizontalReveal, paint_galley_with_find};
use super::find_tool_badge::{measure_closed_tool_badge, paint_closed_tool_badge};
use super::inline::paint_selectable_galley_with_find;
use super::style::muted_text;
use super::why_strip::single_line_elide_job;
use super::{ConversationAction, exact_clicked, exact_hovered};
use crate::mono_text::reinforce_thin_mono_glyphs_on_painter;

// A program can summarize several files in a single row. The count is
// display text only. Keep the one original call and its details intact.
fn file_read_summary(calls: &[ToolCall]) -> Option<(&str, &str)> {
    let [call] = calls else { return None };
    // A blinking marker before a result can put the whole heading in the name.
    let (verb, count) = if call.argument.is_empty() {
        let count = call
            .name
            .strip_prefix("Reading ")?
            .strip_suffix(" (ctrl+o to expand)")?;
        ("Reading", count)
    } else {
        (call.name.as_str(), call.argument.as_str())
    };
    let amount = match (verb, call.preview.as_slice()) {
        ("Read", []) => count,
        ("Reading", []) if !call.argument.is_empty() => count.strip_suffix('…')?,
        ("Reading", [line]) if !line.trim_start().is_empty() => count.strip_suffix('…')?,
        _ => return None,
    };
    let plural = amount
        .strip_suffix(" files")
        .is_some_and(|digits| !digits.starts_with(['0', '+']) && digits.parse::<u64>().is_ok_and(|n| n > 1));
    (amount == "1 file" || plural).then_some((verb, count))
}

fn cached_tool_summary_galleys(
    ui: &Ui,
    calls: &[ToolCall],
    label_width: f32,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
) -> (std::sync::Arc<egui::Galley>, Option<std::sync::Arc<egui::Galley>>) {
    let body = ctx.metrics.body_size;
    let count_font = FontId::proportional(0.83 * body);
    let count_color = theme::FG_SOFT();
    let pixels_per_point = ui.ctx().pixels_per_point();
    let read = file_read_summary(calls);
    let count_galley = ctx
        .pool
        .next_or_layout_keyed(
            ui,
            || {
                LayoutInputs::from_params(LayoutKeyParams {
                    tag: TAG_TOOL_COUNT,
                    content_hash: read.map_or_else(
                        || hash_tagged_u64(TAG_TOOL_COUNT, calls.len() as u64),
                        |(verb, _)| hash_tagged_str(TAG_TOOL_COUNT, verb),
                    ),
                    wrap_width: f32::INFINITY,
                    font: &count_font,
                    line_height: 0.0,
                    text_color: count_color,
                    bg_color: theme::PANEL_BG(),
                    theme: ctx.metrics.theme,
                    zoom: ctx.metrics.zoom,
                    pixels_per_point,
                    indent: 0.0,
                    marker_width: 0.0,
                    style_flags: weight_style_bits(Weight::Regular),
                })
            },
            || {
                let count_label = if let Some((verb, _)) = read {
                    verb.to_owned()
                } else if calls.len() == 1 {
                    "1 tool call".to_owned()
                } else {
                    format!("{} tool calls", calls.len())
                };
                (
                    egui::text::LayoutJob::single_section(
                        count_label,
                        egui::TextFormat::simple(count_font.clone(), count_color),
                    ),
                    Vec::new(),
                )
            },
        )
        .galley;
    let has_summary_names = calls.iter().any(|call| !call.name.is_empty());
    let names_galley = if has_summary_names {
        let names_font = FontId::monospace(0.72 * body);
        let names_color = muted_text(ctx.metrics.theme);
        Some(
            ctx.pool
                .next_or_layout(ui, || {
                    let summary_text =
                        read.map_or_else(|| tool_run_summary_names(calls), |(_, count)| count.to_owned());
                    (
                        single_line_elide_job(
                            &summary_text,
                            (label_width - count_galley.size().x).max(0.0),
                            &names_font,
                            names_color,
                        ),
                        Vec::new(),
                    )
                })
                .galley,
        )
    } else {
        None
    };
    (count_galley, names_galley)
}

/// Render a tool run as a collapsed `"N tool calls"` summary pill, expanding into
/// a bordered list of calls with arguments and preview lines when toggled open.
///
/// A standalone background command or task completion notice is drawn as a quiet
/// one-line row with the look of the tool group row (the label and its result,
/// with failure in [`theme::PALETTE_RED`]).
pub fn render_tool_run(
    ui: &mut Ui,
    calls: &[ToolCall],
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
    opening: Option<&mut f32>,
) {
    if !ctx.tool_expanded
        && let Some(fp) = ctx.find.as_deref_mut()
    {
        fp.suppress_painted_count_for_active_block();
    }
    if calls.len() == 1 && is_background_notice_tool_call(&calls[0]) {
        render_background_notice_row(ui, &calls[0], ctx, opening);
        return;
    }
    ui.vertical(|ui| {
        ui.set_max_width(ctx.column_width);
        // Keep item_spacing at zero so the pill hit rect does not bleed into the gap below.
        ui.spacing_mut().item_spacing = Vec2::ZERO;

        let body = ctx.metrics.body_size;
        let icon_w = 0.78 * body;
        let gap = 0.5 * body;
        // The last label can use the trailing space and half its leading gap.
        let label_width = ctx.column_width - icon_w - 1.5 * gap;
        let (count_galley, names_galley) = cached_tool_summary_galleys(ui, calls, label_width, ctx);
        let badge = (!ctx.tool_expanded).then(|| {
            measure_closed_tool_badge(
                ui,
                ctx.block_id,
                ctx.metrics.zoom,
                ctx.metrics.theme,
                ctx.find.as_deref_mut(),
            )
        });
        let badge = badge.flatten();

        let badge_extra = badge.as_ref().map_or(0.0, |b| gap + b.size.x);
        let natural_w = icon_w
            + gap
            + count_galley.size().x
            + names_galley.as_ref().map_or(0.0, |g| gap + g.size().x)
            + badge_extra
            + gap;
        let hit_w = if names_galley.as_ref().is_some_and(|g| g.elided) {
            ctx.column_width
        } else {
            natural_w.min(ctx.column_width)
        };
        let (hit_rect, hit_response) =
            ui.allocate_exact_size(Vec2::new(hit_w, ctx.metrics.tool_summary_height), Sense::click());

        let hovered = exact_hovered(&hit_response, hit_rect);
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        let muted = muted_text(ctx.metrics.theme);
        // Chevron icon (right when collapsed, down when expanded).
        let chev_center = pos2(hit_rect.min.x + icon_w * 0.5, hit_rect.center().y);
        let chev_color = if hovered { theme::FG_SOFT() } else { muted };
        paint_chevron(ui, chev_center, ctx.metrics.zoom, ctx.tool_expanded, chev_color);

        let count_x = hit_rect.min.x + icon_w + gap;
        let count_pos = pos2(count_x, hit_rect.center().y - count_galley.size().y * 0.5);
        if hovered {
            ui.painter()
                .galley_with_override_text_color(count_pos, count_galley.clone(), theme::FG());
        } else {
            ui.painter().galley(count_pos, count_galley.clone(), theme::FG_SOFT());
        }

        if let Some(names) = names_galley {
            let count_end = count_x + count_galley.size().x;
            paint_summary_names(ui, names, hit_rect, count_end, gap, badge_extra, muted);
        }

        if let Some(badge) = &badge {
            paint_closed_tool_badge(ui.painter(), hit_rect.max.x - gap, hit_rect.center().y, badge);
        }

        let col_right = hit_rect.min.x + ctx.column_width;
        if col_right - hit_rect.max.x >= body {
            let rule_y = hit_rect.center().y;
            ui.painter().line_segment(
                [pos2(hit_rect.max.x, rule_y), pos2(col_right, rule_y)],
                Stroke::new(1.0, theme::BORDER_SUBTLE()),
            );
        }

        if exact_clicked(&hit_response, hit_rect) {
            ctx.actions.push(ConversationAction::ToolRunToggled {
                block_id: ctx.block_id,
                expanded: !ctx.tool_expanded,
            });
        }

        // Expanded tool call list (subtract 2 px for the 1 px left+right frame stroke).
        if ctx.tool_expanded && !calls.is_empty() {
            ui.add_space(6.0 * ctx.metrics.zoom);
            render_expanded_tool_list(ui, calls, ctx, opening);
        }
    });
}

fn paint_summary_names(
    ui: &Ui,
    names: std::sync::Arc<egui::Galley>,
    row: Rect,
    count_end: f32,
    gap: f32,
    badge_extra: f32,
    muted: egui::Color32,
) {
    // A search badge can change independently of the cached label. Keep its original clip.
    let (left, right) = if badge_extra > 0.0 {
        (count_end + gap, row.right() - gap - badge_extra)
    } else {
        let room = row.right() - count_end - names.size().x;
        if room + 0.5 < gap * 0.5 {
            return;
        }
        (count_end + room.clamp(gap * 0.5, gap), row.right())
    };
    if right - left <= 4.0 {
        return;
    }
    let clip = Rect::from_min_max(pos2(left, row.top()), pos2(right, row.bottom()));
    let origin = pos2(left, row.center().y - names.size().y * 0.5);
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(clip));
    let _ = reinforce_thin_mono_glyphs_on_painter(ui.ctx(), ui.layer_id(), &painter, origin, &names, muted);
    painter.galley(origin, names, muted);
}

fn render_expanded_tool_list(
    ui: &mut Ui,
    calls: &[ToolCall],
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
    mut opening: Option<&mut f32>,
) {
    let inner_width = (ctx.column_width - 2.0).max(40.0);
    let list_frame = Frame::new()
        .fill(theme::PANEL_BG())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(ctx.metrics.block_corner_radius())
        .inner_margin(Margin::ZERO);

    list_frame.show(ui, |ui| {
        ui.set_width(inner_width);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        for (i, call) in calls.iter().enumerate() {
            if i > 0 {
                let (sep, _) = ui.allocate_exact_size(Vec2::new(inner_width, 1.0), Sense::hover());
                ui.painter().line_segment(
                    [pos2(sep.min.x, sep.min.y), pos2(sep.max.x, sep.min.y)],
                    Stroke::new(1.0, theme::BORDER_SUBTLE()),
                );
            }
            render_tool_call_row(ui, call, ctx, opening.take());
        }
    });
}

fn include_first_line(bottom: Option<&mut f32>, y: f32, galley: &egui::Galley) {
    if let Some(bottom) = bottom
        && let Some(row) = galley.rows.first()
    {
        *bottom = bottom.max(y + row.pos.y + row.visuals.mesh_bounds.bottom());
    }
}

fn render_tool_call_row(
    ui: &mut Ui,
    call: &ToolCall,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
    mut opening: Option<&mut f32>,
) {
    let pad_x = super::style::scale_i8(12.0, ctx.metrics.zoom);
    let pad_y = super::style::scale_i8(6.0, ctx.metrics.zoom);
    Frame::new()
        .inner_margin(Margin::symmetric(pad_x, pad_y))
        .show(ui, |ui| {
            ui.set_min_height((ctx.metrics.tool_row_min_height - f32::from(pad_y) * 2.0).max(16.0));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(0.0, 3.0 * ctx.metrics.zoom);
                let width = ui.available_width();
                let name_font = FontId::proportional(12.5 * ctx.metrics.zoom);
                let name_color = theme::FG();
                let pixels_per_point = ui.ctx().pixels_per_point();
                let name_galley = ctx
                    .pool
                    .next_or_layout_keyed(
                        ui,
                        || {
                            LayoutInputs::from_params(LayoutKeyParams {
                                tag: TAG_TOOL_ROW_NAME,
                                content_hash: hash_tagged_str(TAG_TOOL_ROW_NAME, &call.name),
                                wrap_width: width,
                                font: &name_font,
                                line_height: 0.0,
                                text_color: name_color,
                                bg_color: theme::PANEL_BG(),
                                theme: ctx.metrics.theme,
                                zoom: ctx.metrics.zoom,
                                pixels_per_point,
                                indent: 0.0,
                                marker_width: 0.0,
                                style_flags: weight_style_bits(Weight::Semibold),
                            })
                        },
                        || {
                            let mut name_job = egui::text::LayoutJob::single_section(
                                call.name.clone(),
                                typeface::format(&name_font, name_color, Weight::Semibold),
                            );
                            name_job.wrap.max_width = width;
                            (name_job, Vec::new())
                        },
                    )
                    .galley;
                let min_name_w = (38.0 * ctx.metrics.zoom).max(name_galley.size().x).min(width);
                let gap = 10.0 * ctx.metrics.zoom;
                // Keep at least four body em for the argument beside the name.
                let stacked = !call.argument.is_empty()
                    && (name_galley.rows.len() > 1 || width - min_name_w - gap < 4.0 * ctx.metrics.body_size);
                let fields = |ui: &mut Ui| {
                    if !stacked {
                        ui.spacing_mut().item_spacing = Vec2::new(gap, 0.0);
                    }
                    paint_galley_with_find(
                        ui,
                        &name_galley,
                        horizon_core::FindRole::Tool,
                        HorizontalReveal::None,
                        ctx.find.as_deref_mut(),
                        |ui| {
                            let (name_rect, _) =
                                ui.allocate_exact_size(Vec2::new(min_name_w, name_galley.size().y), Sense::hover());
                            include_first_line(opening.as_deref_mut(), name_rect.top(), &name_galley);
                            ui.painter()
                                .galley(name_rect.min, std::sync::Arc::clone(&name_galley), theme::FG());
                            (name_rect, ())
                        },
                    );

                    if !call.argument.is_empty() {
                        let arg_w = ui.available_width().max(40.0);
                        let arg_cached = ctx.pool.next_or_layout(ui, || {
                            let mut job = egui::text::LayoutJob::single_section(
                                call.argument.clone(),
                                typeface::format(
                                    &FontId::monospace(11.5 * ctx.metrics.zoom),
                                    muted_text(ctx.metrics.theme),
                                    Weight::Regular,
                                ),
                            );
                            job.wrap.max_width = arg_w;
                            (job, Vec::new())
                        });
                        let (arg, _) = paint_selectable_galley_with_find(
                            ui,
                            &arg_cached,
                            horizon_core::FindRole::Tool,
                            ctx.find.as_deref_mut(),
                        );
                        include_first_line(opening.as_deref_mut(), arg.rect.top(), &arg_cached.galley);
                    }
                };
                if stacked {
                    ui.vertical(fields);
                } else {
                    ui.horizontal(fields);
                }

                render_tool_call_preview_lines(ui, call, ctx, opening);
            });
        });
}

fn render_tool_call_preview_lines(
    ui: &mut Ui,
    call: &ToolCall,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
    mut opening: Option<&mut f32>,
) {
    let failure_notice = is_background_notice_tool_call(call) && is_background_notice_failure(call);
    for line in &call.preview {
        let preview_w = (ui.available_width() - 12.0 * ctx.metrics.zoom).max(40.0);
        let preview_color = if failure_notice {
            theme::PALETTE_RED()
        } else {
            muted_text(ctx.metrics.theme)
        };
        let cached = ctx.pool.next_or_layout(ui, || {
            let mut job = egui::text::LayoutJob::single_section(
                line.clone(),
                typeface::format(
                    &FontId::monospace(11.0 * ctx.metrics.zoom),
                    preview_color,
                    Weight::Regular,
                ),
            );
            job.wrap.max_width = preview_w;
            (job, Vec::new())
        });
        ui.horizontal(|ui| {
            ui.add_space(12.0 * ctx.metrics.zoom);
            let (response, _) =
                paint_selectable_galley_with_find(ui, &cached, horizon_core::FindRole::Tool, ctx.find.as_deref_mut());
            include_first_line(opening.take(), response.rect.top(), &cached.galley);
        });
    }
}

fn cached_background_notice_galleys(
    ui: &Ui,
    call: &ToolCall,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
    result_color: egui::Color32,
) -> (std::sync::Arc<egui::Galley>, std::sync::Arc<egui::Galley>) {
    let body = ctx.metrics.body_size;
    let icon_w = 0.78 * body;
    let gap = 0.5 * body;
    let result_text = call.preview.first().map_or("", String::as_str);
    let result_font = FontId::monospace(0.72 * body);
    let result_galley = ctx
        .pool
        .next_or_layout(ui, || {
            (
                egui::text::LayoutJob::single_section(
                    result_text.to_owned(),
                    egui::TextFormat::simple(result_font, result_color),
                ),
                Vec::new(),
            )
        })
        .galley;

    let label_max_w = (ctx.column_width - icon_w - gap * 3.0 - result_galley.size().x).max(60.0);
    let label_font = FontId::proportional(0.83 * body);
    let label_color = theme::FG_SOFT();
    let label_galley = ctx
        .pool
        .next_or_layout(ui, || {
            let mut job = egui::text::LayoutJob::single_section(
                call.argument.clone(),
                egui::TextFormat::simple(label_font, label_color),
            );
            job.wrap.max_width = label_max_w;
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            (job, Vec::new())
        })
        .galley;
    (label_galley, result_galley)
}

fn render_background_notice_row(
    ui: &mut Ui,
    call: &ToolCall,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
    opening: Option<&mut f32>,
) {
    ui.vertical(|ui| {
        ui.set_max_width(ctx.column_width);
        ui.spacing_mut().item_spacing = Vec2::ZERO;

        let body = ctx.metrics.body_size;
        let muted = muted_text(ctx.metrics.theme);
        let failed = is_background_notice_failure(call);
        let result_color = if failed { theme::PALETTE_RED() } else { muted };
        let (label_galley, result_galley) = cached_background_notice_galleys(ui, call, ctx, result_color);
        let badge = (!ctx.tool_expanded)
            .then(|| {
                measure_closed_tool_badge(
                    ui,
                    ctx.block_id,
                    ctx.metrics.zoom,
                    ctx.metrics.theme,
                    ctx.find.as_deref_mut(),
                )
            })
            .flatten();

        let icon_w = 0.78 * body;
        let gap = 0.5 * body;
        let badge_extra = badge.as_ref().map_or(0.0, |b| gap + b.size.x);
        let natural_w = icon_w + gap + label_galley.size().x + gap + result_galley.size().x + badge_extra + gap;
        let hit_w = natural_w.min(ctx.column_width);
        let (hit_rect, hit_response) =
            ui.allocate_exact_size(Vec2::new(hit_w, ctx.metrics.tool_summary_height), Sense::click());

        let hovered = exact_hovered(&hit_response, hit_rect);
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        let chev_center = pos2(hit_rect.min.x + icon_w * 0.5, hit_rect.center().y);
        let chev_color = if failed {
            theme::PALETTE_RED()
        } else if hovered {
            theme::FG_SOFT()
        } else {
            muted
        };
        paint_chevron(ui, chev_center, ctx.metrics.zoom, ctx.tool_expanded, chev_color);

        let label_x = hit_rect.min.x + icon_w + gap;
        let label_clip_max_x = (hit_rect.max.x - gap - badge_extra).max(label_x);
        let label_pos = pos2(label_x, hit_rect.center().y - label_galley.size().y * 0.5);
        let label_clip = Rect::from_min_max(pos2(label_x, hit_rect.min.y), pos2(label_clip_max_x, hit_rect.max.y));
        if label_clip.width() > 4.0 {
            let label_painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(label_clip));
            if hovered {
                label_painter.galley_with_override_text_color(label_pos, label_galley.clone(), theme::FG());
            } else {
                label_painter.galley(label_pos, label_galley.clone(), theme::FG_SOFT());
            }
        }

        let result_x = label_x + label_galley.size().x + gap;
        let result_clip = Rect::from_min_max(
            pos2(result_x, hit_rect.min.y),
            pos2((hit_rect.max.x - gap - badge_extra).max(result_x), hit_rect.max.y),
        );
        if result_clip.width() > 4.0 {
            let origin = pos2(result_x, hit_rect.center().y - result_galley.size().y * 0.5);
            let clipped_painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(result_clip));
            let _ = reinforce_thin_mono_glyphs_on_painter(
                ui.ctx(),
                ui.layer_id(),
                &clipped_painter,
                origin,
                &result_galley,
                result_color,
            );
            clipped_painter.galley(origin, result_galley, result_color);
        }

        if let Some(badge) = &badge {
            paint_closed_tool_badge(ui.painter(), hit_rect.max.x - gap, hit_rect.center().y, badge);
        }

        let col_right = hit_rect.min.x + ctx.column_width;
        if col_right - hit_rect.max.x >= body {
            let rule_y = hit_rect.center().y;
            ui.painter().line_segment(
                [pos2(hit_rect.max.x, rule_y), pos2(col_right, rule_y)],
                Stroke::new(1.0, theme::BORDER_SUBTLE()),
            );
        }

        if exact_clicked(&hit_response, hit_rect) {
            ctx.actions.push(ConversationAction::ToolRunToggled {
                block_id: ctx.block_id,
                expanded: !ctx.tool_expanded,
            });
        }

        if ctx.tool_expanded {
            ui.add_space(6.0 * ctx.metrics.zoom);
            render_expanded_tool_list(ui, std::slice::from_ref(call), ctx, opening);
        }
    });
}

fn tool_run_summary_names(calls: &[ToolCall]) -> String {
    let mut order: Vec<&str> = Vec::new();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for call in calls {
        let name = call.name.as_str();
        if !counts.contains_key(name) {
            order.push(name);
        }
        *counts.entry(name).or_insert(0) += 1;
    }
    let mut out = String::new();
    for (idx, name) in order.into_iter().enumerate() {
        if idx > 0 {
            out.push_str(" · ");
        }
        out.push_str(name);
        if let Some(&count) = counts.get(name)
            && count > 1
        {
            let _ = write!(out, " ×{count}");
        }
    }
    out
}

fn paint_chevron(ui: &Ui, center: egui::Pos2, zoom: f32, expanded: bool, color: egui::Color32) {
    let stroke = Stroke::new((1.5 * zoom).max(1.0), color);
    let r = 3.2 * zoom;
    if expanded {
        let a = pos2(center.x - r, center.y - r * 0.45);
        let b = pos2(center.x, center.y + r * 0.55);
        let c = pos2(center.x + r, center.y - r * 0.45);
        ui.painter().line_segment([a, b], stroke);
        ui.painter().line_segment([b, c], stroke);
    } else {
        let a = pos2(center.x - r * 0.45, center.y - r);
        let b = pos2(center.x + r * 0.55, center.y);
        let c = pos2(center.x - r * 0.45, center.y + r);
        ui.painter().line_segment([a, b], stroke);
        ui.painter().line_segment([b, c], stroke);
    }
}
