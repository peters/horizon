//! Block and node renderers for person messages, agent prose, headings, lists, and quotes.

use egui::{Align, CornerRadius, Frame, Layout, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2};
use horizon_conversation::{Block, BlockBody, BlockId, ListItem, Node};

use crate::theme;
use crate::typeface::Weight;

use super::cache::{hash_inline_slice, hash_tagged_str};
use super::code::render_code_block;
use super::inline::{GalleyPool, build_inlines_job, paint_selectable_galley};
use super::question::render_question_card;
use super::style::{ConversationMetrics, MAX_RENDER_DEPTH};
use super::table::render_table;
use super::tool_run::render_tool_run;
use super::{ConversationAction, EmbedPainter};

/// Context passed into per-block rendering.
pub struct BlockRenderCtx<'a, 'b> {
    pub block_id: BlockId,
    pub column_width: f32,
    pub metrics: &'a ConversationMetrics,
    pub tool_expanded: bool,
    pub pool: &'a mut GalleyPool<'b>,
    pub embed_painter: &'a mut dyn EmbedPainter,
    pub actions: &'a mut Vec<ConversationAction>,
}

/// Render one conversation [`Block`] inside the centered reading column.
pub fn render_block(ui: &mut Ui, block: &Block, ctx: &mut BlockRenderCtx<'_, '_>) {
    match &block.body {
        BlockBody::Person(nodes) => render_person_block(ui, nodes, ctx),
        BlockBody::Agent(nodes) => render_agent_block(ui, nodes, ctx),
        BlockBody::ToolRun(calls) => render_tool_run(ui, calls, ctx),
        BlockBody::Question(question) => render_question_card(ui, question, ctx),
        BlockBody::Divider(label) => render_divider(ui, label, ctx),
    }
}

fn render_divider(ui: &mut Ui, label: &str, ctx: &mut BlockRenderCtx<'_, '_>) {
    let font = egui::FontId::proportional((11.5 * ctx.metrics.zoom).max(8.5));
    let label_color = theme::FG_SOFT();
    let rule_color = ConversationMetrics::quote_bar_color();
    let height = (ctx.metrics.body_line_height + 6.0 * ctx.metrics.zoom).max(20.0 * ctx.metrics.zoom);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ctx.column_width, height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let gap = 10.0 * ctx.metrics.zoom;
    let max_label_width = (ctx.column_width - gap * 2.0 - 24.0 * ctx.metrics.zoom).max(40.0);
    let cached = ctx.pool.next_or_layout(ui, || {
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = max_label_width;
        job.append(
            label,
            0.0,
            egui::TextFormat {
                font_id: font.clone(),
                color: label_color,
                ..Default::default()
            },
        );
        (job, Vec::new())
    });
    let galley_size = cached.galley.size();
    let center_y = rect.center().y;
    let label_x = rect.center().x - galley_size.x * 0.5;
    let label_y = center_y - galley_size.y * 0.5;

    let stroke = Stroke::new((1.0 * ctx.metrics.zoom).max(0.75), rule_color);
    let left_end = (label_x - gap).max(rect.min.x);
    if left_end > rect.min.x + 2.0 {
        ui.painter()
            .line_segment([pos2(rect.min.x, center_y), pos2(left_end, center_y)], stroke);
    }
    let right_start = (label_x + galley_size.x + gap).min(rect.max.x);
    if rect.max.x > right_start + 2.0 {
        ui.painter()
            .line_segment([pos2(right_start, center_y), pos2(rect.max.x, center_y)], stroke);
    }
    ui.painter().galley(pos2(label_x, label_y), cached.galley, label_color);
}

fn render_person_block(ui: &mut Ui, nodes: &[Node], ctx: &mut BlockRenderCtx<'_, '_>) {
    let max_bubble_width = (ctx.column_width * ctx.metrics.person_max_width_ratio).max(80.0);
    let pad_x = f32::from(ctx.metrics.bubble_pad_x) * 2.0;
    let inner_max_width = (max_bubble_width - pad_x - 2.0).max(40.0);

    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
        ui.set_max_width(ctx.column_width);
        let frame = Frame::new()
            .fill(ConversationMetrics::person_bubble_fill())
            .stroke(ConversationMetrics::person_bubble_border())
            .corner_radius(ctx.metrics.bubble_corner_radius())
            .inner_margin(ctx.metrics.person_bubble_margin());

        frame.show(ui, |ui| {
            ui.set_max_width(inner_max_width);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(0.0, ctx.metrics.node_gap);
                render_nodes(
                    ui,
                    nodes,
                    inner_max_width,
                    theme::FG(),
                    ctx.metrics.person_line_height,
                    0,
                    ctx,
                );
            });
        });
    });
}

fn render_agent_block(ui: &mut Ui, nodes: &[Node], ctx: &mut BlockRenderCtx<'_, '_>) {
    ui.vertical(|ui| {
        ui.set_width(ctx.column_width);
        ui.spacing_mut().item_spacing = Vec2::new(0.0, ctx.metrics.node_gap);
        render_nodes(
            ui,
            nodes,
            ctx.column_width,
            theme::FG(),
            ctx.metrics.body_line_height,
            0,
            ctx,
        );
    });
}

fn render_nodes(
    ui: &mut Ui,
    nodes: &[Node],
    wrap_width: f32,
    text_color: egui::Color32,
    line_height: f32,
    depth: usize,
    ctx: &mut BlockRenderCtx<'_, '_>,
) {
    if depth > MAX_RENDER_DEPTH {
        return;
    }

    for (idx, node) in nodes.iter().enumerate() {
        match node {
            Node::Paragraph(inlines) => {
                let font = ctx.metrics.body_font();
                let key_hash = hash_inline_slice(10, inlines);
                let cached = ctx.pool.next_or_layout_keyed(ui, key_hash, || {
                    build_inlines_job(
                        inlines,
                        &font,
                        text_color,
                        Weight::Regular,
                        line_height,
                        wrap_width,
                        ctx.metrics,
                    )
                });
                let (_, clicked) = paint_selectable_galley(ui, &cached);
                if let Some(url) = clicked {
                    ctx.actions.push(ConversationAction::LinkClicked(url));
                }
            }
            Node::Heading { level, text } => {
                if idx > 0 {
                    ui.add_space(6.0 * ctx.metrics.zoom);
                }
                let font = ctx.metrics.heading_font(*level);
                let color = ConversationMetrics::heading_color(*level);
                let weight = if *level <= 3 { Weight::Bold } else { Weight::Semibold };
                let heading_lh = font.size * 1.3;
                let key_hash = hash_inline_slice(11u8.wrapping_add(*level), text);
                let cached = ctx.pool.next_or_layout_keyed(ui, key_hash, || {
                    build_inlines_job(text, &font, color, weight, heading_lh, wrap_width, ctx.metrics)
                });
                let (_, clicked) = paint_selectable_galley(ui, &cached);
                if let Some(url) = clicked {
                    ctx.actions.push(ConversationAction::LinkClicked(url));
                }
            }
            Node::List { ordered, start, items } => {
                render_list(
                    ui,
                    *ordered,
                    *start,
                    items,
                    wrap_width,
                    text_color,
                    line_height,
                    depth,
                    ctx,
                );
            }
            Node::Quote(children) => {
                render_quote(ui, children, wrap_width, line_height, depth, ctx);
            }
            Node::Code { language, text, tokens } => {
                render_code_block(
                    ui,
                    ctx.block_id,
                    idx,
                    language.as_deref(),
                    text,
                    tokens,
                    wrap_width,
                    ctx.metrics,
                    ctx.pool,
                    ctx.actions,
                );
            }
            Node::Table { head, rows } => {
                render_table(
                    ui,
                    ctx.block_id,
                    idx,
                    head,
                    rows,
                    wrap_width,
                    ctx.metrics,
                    ctx.pool,
                    ctx.actions,
                );
            }
            Node::Embed(embed) => {
                if let Some(action) = ctx
                    .embed_painter
                    .paint_embed(ui, ctx.block_id, embed, wrap_width, ctx.metrics)
                {
                    ctx.actions.push(action);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_list(
    ui: &mut Ui,
    ordered: bool,
    start: u64,
    items: &[ListItem],
    wrap_width: f32,
    text_color: egui::Color32,
    line_height: f32,
    depth: usize,
    ctx: &mut BlockRenderCtx<'_, '_>,
) {
    if depth >= MAX_RENDER_DEPTH {
        return;
    }

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(0.0, ctx.metrics.list_item_gap);
        let ordered_marker_col = if ordered {
            ordered_marker_col_width_cached(ui, start, items.len(), wrap_width, ctx.metrics, ctx.pool)
        } else {
            ctx.metrics.list_indent
        };
        let marker_gap = ORDERED_MARKER_GAP * ctx.metrics.zoom;
        for (i, item) in items.iter().enumerate() {
            let is_task = item.task.is_some();
            let marker_col = if is_task {
                ctx.metrics.task_checkbox_size + ctx.metrics.task_gap + 2.0 * ctx.metrics.zoom
            } else if ordered {
                ordered_marker_col
            } else {
                ctx.metrics.list_indent
            };
            let item_wrap = (wrap_width - marker_col).max(40.0);

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let (marker_rect, _) = ui.allocate_exact_size(Vec2::new(marker_col, line_height), Sense::hover());

                if let Some(checked) = item.task {
                    let size = ctx.metrics.task_checkbox_size;
                    let box_rect = Rect::from_min_size(
                        pos2(
                            marker_rect.min.x + 2.0 * ctx.metrics.zoom,
                            marker_rect.min.y + (marker_rect.height() - size) * 0.5,
                        ),
                        Vec2::splat(size),
                    );
                    paint_task_checkbox(ui, box_rect, checked, ctx.metrics);
                } else {
                    let marker_hash = if ordered {
                        let num = start.saturating_add(i as u64);
                        num.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x4c49_5354
                    } else {
                        hash_tagged_str(
                            21,
                            match depth % 3 {
                                0 => "•",
                                1 => "◦",
                                _ => "▪",
                            },
                        )
                    };
                    let font = ctx.metrics.body_font();
                    let cached_marker = ctx.pool.next_or_layout_keyed(ui, marker_hash, || {
                        let marker = if ordered {
                            let num = start.saturating_add(i as u64);
                            format!("{num}.")
                        } else {
                            match depth % 3 {
                                0 => "•".to_owned(),
                                1 => "◦".to_owned(),
                                _ => "▪".to_owned(),
                            }
                        };
                        let job = egui::text::LayoutJob::single_section(
                            marker,
                            egui::TextFormat::simple(font, theme::FG_SOFT()),
                        );
                        (job, Vec::new())
                    });
                    let galley = cached_marker.galley;
                    let pos = pos2(
                        marker_rect.min.x + (marker_col - galley.size().x - marker_gap).max(0.0),
                        marker_rect.min.y + (line_height - galley.size().y) * 0.5,
                    );
                    ui.painter().galley(pos, galley, theme::FG_SOFT());
                }

                ui.vertical(|ui| {
                    ui.set_width(item_wrap);
                    ui.spacing_mut().item_spacing = Vec2::new(0.0, ctx.metrics.list_item_gap);
                    render_nodes(ui, &item.nodes, item_wrap, text_color, line_height, depth + 1, ctx);
                });
            });
        }
    });
}

/// Clear gap between an ordered or unordered list marker and the item body, in unscaled points.
pub(super) const ORDERED_MARKER_GAP: f32 = 6.0;

fn ordered_marker_col_width_cached(
    ui: &Ui,
    start: u64,
    item_count: usize,
    wrap_width: f32,
    metrics: &ConversationMetrics,
    pool: &mut GalleyPool<'_>,
) -> f32 {
    let max_num = start.saturating_add(item_count.saturating_sub(1) as u64);
    let max_key = max_num.wrapping_mul(0x517c_c1b7_2722_0a95) ^ 0x4f4d_4158;
    let font = metrics.body_font();
    let max_g = pool.next_or_layout_keyed(ui, max_key, || {
        let max_label = format!("{max_num}.");
        (
            egui::text::LayoutJob::single_section(max_label, egui::TextFormat::simple(font.clone(), theme::FG_SOFT())),
            Vec::new(),
        )
    });
    let digits = max_num.to_string().len();
    let zero_key = (digits as u64).wrapping_mul(0x517c_c1b7_2722_0a95) ^ 0x4f5a_4552;
    let zero_g = pool.next_or_layout_keyed(ui, zero_key, || {
        let zero_sample = format!("{}.", "0".repeat(digits));
        (
            egui::text::LayoutJob::single_section(zero_sample, egui::TextFormat::simple(font, theme::FG_SOFT())),
            Vec::new(),
        )
    });
    let max_width = max_g.galley.size().x.max(zero_g.galley.size().x);
    let needed = max_width + ORDERED_MARKER_GAP * metrics.zoom;
    let cap = (wrap_width * 0.4).max(metrics.list_indent);
    needed.max(metrics.list_indent).min(cap)
}

/// Compute a uniform marker column width for an ordered list so multi-digit
/// markers (`10.`, `100.`, etc.) keep [`ORDERED_MARKER_GAP`] of clear space
/// after the period while 1-digit lists keep [`ConversationMetrics::list_indent`].
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn ordered_marker_col_width(
    ui: &Ui,
    start: u64,
    item_count: usize,
    wrap_width: f32,
    metrics: &ConversationMetrics,
) -> f32 {
    let max_num = start.saturating_add(item_count.saturating_sub(1) as u64);
    let max_label = format!("{max_num}.");
    let digits = max_label.len().saturating_sub(1);
    let zero_sample = format!("{}.", "0".repeat(digits));
    let font = metrics.body_font();
    let max_width = ui
        .painter()
        .layout_no_wrap(max_label, font.clone(), theme::FG_SOFT())
        .size()
        .x
        .max(
            ui.painter()
                .layout_no_wrap(zero_sample, font, theme::FG_SOFT())
                .size()
                .x,
        );
    let needed = max_width + ORDERED_MARKER_GAP * metrics.zoom;
    let cap = (wrap_width * 0.4).max(metrics.list_indent);
    needed.max(metrics.list_indent).min(cap)
}

/// Paint a rounded task/multi-select checkbox inside `box_rect`.
pub(super) fn paint_task_checkbox(ui: &Ui, box_rect: Rect, checked: bool, metrics: &ConversationMetrics) {
    let size = box_rect.width().min(box_rect.height());
    let radius = CornerRadius::same(super::style::scale_u8(4.0, metrics.zoom));
    if checked {
        ui.painter().rect_filled(box_rect, radius, theme::ACCENT());
        let stroke = Stroke::new((1.8 * metrics.zoom).max(1.2), theme::BG());
        let p1 = pos2(box_rect.min.x + size * 0.24, box_rect.min.y + size * 0.52);
        let p2 = pos2(box_rect.min.x + size * 0.44, box_rect.min.y + size * 0.72);
        let p3 = pos2(box_rect.min.x + size * 0.78, box_rect.min.y + size * 0.30);
        ui.painter().line_segment([p1, p2], stroke);
        ui.painter().line_segment([p2, p3], stroke);
    } else {
        ui.painter().rect_stroke(
            box_rect,
            radius,
            Stroke::new((1.5 * metrics.zoom).max(1.0), theme::FG_DIM()),
            StrokeKind::Inside,
        );
    }
}

fn render_quote(
    ui: &mut Ui,
    children: &[Node],
    wrap_width: f32,
    line_height: f32,
    depth: usize,
    ctx: &mut BlockRenderCtx<'_, '_>,
) {
    if depth >= MAX_RENDER_DEPTH {
        return;
    }
    let indent = ctx.metrics.quote_bar_width + ctx.metrics.quote_pad_left;
    let inner_width = (wrap_width - indent).max(40.0);

    let response = ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.add_space(indent);
        ui.vertical(|ui| {
            ui.set_width(inner_width);
            ui.spacing_mut().item_spacing = Vec2::new(0.0, ctx.metrics.node_gap * 0.7);
            render_nodes(ui, children, inner_width, theme::FG_SOFT(), line_height, depth + 1, ctx);
        });
    });

    let bar_rect = Rect::from_min_max(
        pos2(
            response.response.rect.min.x,
            response.response.rect.min.y + 2.0 * ctx.metrics.zoom,
        ),
        pos2(
            response.response.rect.min.x + ctx.metrics.quote_bar_width,
            (response.response.rect.max.y - 2.0 * ctx.metrics.zoom)
                .max(response.response.rect.min.y + 4.0 * ctx.metrics.zoom),
        ),
    );
    ui.painter()
        .rect_filled(bar_rect, 1.5, ConversationMetrics::quote_bar_color());
}
