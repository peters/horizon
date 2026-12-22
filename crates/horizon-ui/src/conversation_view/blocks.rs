//! Block and node renderers for person messages, agent prose, headings, lists, and quotes.

use egui::{Align, CornerRadius, Frame, Layout, Margin, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2};
use horizon_conversation::lane::is_lane_row_candidate;
use horizon_conversation::{Block, BlockBody, BlockId, ListItem, Node, questions_waiting_label};

use crate::theme;
use crate::typeface::Weight;

use super::cache::{
    LayoutInputs, LayoutKeyParams, STYLE_FLAG_ORDERED_LIST, TAG_HEADING, TAG_LIST_MARKER_ORDERED,
    TAG_LIST_MARKER_UNORDERED, TAG_ORDERED_MARKER_MAX, TAG_ORDERED_MARKER_ZERO, TAG_PARAGRAPH, address_style_bits,
    hash_inline_slice, hash_tagged_str, hash_tagged_u64, heading_level_style_bits, list_depth_style_bits,
    weight_style_bits,
};
use super::code::render_code_block;
use super::find::{FindPaint, HorizontalReveal, paint_galley_with_find};
use super::inline::{
    GalleyPool, PARAGRAPH_CHUNK_LINES, build_inlines_job, count_inline_newlines, paint_selectable_galley_with_find,
    split_inlines_into_line_chunks, with_reply_addresses,
};
use super::lane_row::render_lane_row_candidate;
use super::question::render_question_card;
use super::style::{ConversationMetrics, MAX_RENDER_DEPTH, muted_text};
use super::table::render_table;
use super::tool_run::render_tool_run;
use super::{ConversationAction, EmbedPainter};

/// Minimum content wrap width (logical points) shared across person bubbles,
/// quotes, and list item bodies.
const MIN_CONTAINER_WRAP_WIDTH: f32 = 40.0;

/// Whether nodes at `depth` are rendered (`depth <= MAX_RENDER_DEPTH`).
#[must_use]
pub(super) const fn can_render_nodes(depth: usize) -> bool {
    depth <= MAX_RENDER_DEPTH
}

/// Whether a container (`Node::List` or `Node::Quote`) at `depth` descends into
/// its children (`depth < MAX_RENDER_DEPTH`).
#[must_use]
pub(super) const fn can_descend_container(depth: usize) -> bool {
    depth < MAX_RENDER_DEPTH
}

/// Compute `(margin, inner_max_width)` for a [`BlockBody::Person`] bubble inside
/// `column_width`. In a wide column the bubble stops at `person_max_width`.
#[must_use]
pub(super) fn person_bubble_horizontal_metrics(column_width: f32, metrics: &ConversationMetrics) -> (Margin, f32) {
    let max_bubble_width = (column_width * metrics.person_max_width_ratio)
        .min(metrics.person_max_width)
        .max(80.0)
        .min(column_width);
    let margin = metrics.person_bubble_margin(column_width);
    let inner_max_width = (max_bubble_width - margin.sum().x).max(MIN_CONTAINER_WRAP_WIDTH);
    (margin, inner_max_width)
}

/// Root `(nodes, wrap_width)` for any [`BlockBody`] that can hold [`Node`]s.
#[must_use]
pub(super) fn block_node_root<'a>(
    body: &'a BlockBody,
    column_width: f32,
    metrics: &ConversationMetrics,
) -> Option<(&'a [Node], f32)> {
    match body {
        BlockBody::Person(nodes) => Some((
            nodes.as_slice(),
            person_bubble_horizontal_metrics(column_width, metrics).1,
        )),
        BlockBody::Agent(nodes) => Some((nodes.as_slice(), column_width)),
        BlockBody::ToolRun(_) | BlockBody::Question(_) | BlockBody::Divider(_) | BlockBody::QuestionsWaiting(_) => None,
    }
}

/// Compute `(indent, inner_width)` for a [`Node::Quote`] inside `wrap_width`.
#[must_use]
pub(super) fn quote_horizontal_metrics(wrap_width: f32, metrics: &ConversationMetrics) -> (f32, f32) {
    let indent = metrics.quote_bar_width + metrics.quote_pad_left;
    let inner_width = (wrap_width - indent).max(MIN_CONTAINER_WRAP_WIDTH);
    (indent, inner_width)
}

/// Marker column width for a task list item (`[ ]` or `[x]`).
#[must_use]
pub(super) fn task_item_marker_col_width(metrics: &ConversationMetrics) -> f32 {
    metrics.task_checkbox_size + metrics.task_gap + 2.0 * metrics.zoom
}

/// Marker column width for one [`ListItem`] given whether the enclosing list is
/// `ordered` and its precomputed `ordered_marker_col` width.
#[must_use]
pub(super) fn list_item_marker_col_width(
    item: &ListItem,
    ordered: bool,
    ordered_marker_col: f32,
    metrics: &ConversationMetrics,
) -> f32 {
    if item.task.is_some() {
        task_item_marker_col_width(metrics)
    } else if ordered {
        ordered_marker_col
    } else {
        metrics.list_indent
    }
}

/// Content wrap width for a [`ListItem`] body after reserving `marker_col`.
#[must_use]
pub(super) fn list_item_wrap_width(wrap_width: f32, marker_col: f32) -> f32 {
    (wrap_width - marker_col).max(MIN_CONTAINER_WRAP_WIDTH)
}

/// Geometry and numbering inputs for computing a [`Node::List`]'s marker column width.
#[derive(Clone, Copy, Debug)]
pub(super) struct ListMarkerInputs {
    pub ordered: bool,
    pub start: u64,
    pub item_count: usize,
    pub wrap_width: f32,
    pub indent: f32,
}

/// Context passed into per-block rendering.
pub struct BlockRenderCtx<'a, 'b, 'c> {
    pub block_id: BlockId,
    pub column_width: f32,
    pub metrics: &'a ConversationMetrics,
    pub tool_expanded: bool,
    pub lane_rows: bool,
    pub pool: &'a mut GalleyPool<'b>,
    pub embed_painter: &'a mut dyn EmbedPainter,
    pub actions: &'a mut Vec<ConversationAction>,
    pub find: Option<&'a mut FindPaint<'c>>,
}

/// Render one conversation [`Block`] inside the centered reading column.
pub fn render_block(ui: &mut Ui, block: &Block, ctx: &mut BlockRenderCtx<'_, '_, '_>) {
    match &block.body {
        BlockBody::Person(nodes) => render_person_block(ui, nodes, ctx),
        BlockBody::Agent(nodes) => render_agent_block(ui, nodes, ctx),
        BlockBody::ToolRun(calls) => render_tool_run(ui, calls, ctx, None),
        BlockBody::Question(question) => render_question_card(ui, question, ctx),
        BlockBody::Divider(label) => render_divider(ui, label, ctx),
        BlockBody::QuestionsWaiting(count) => render_divider(ui, &questions_waiting_label(*count), ctx),
    }
}

/// The initial estimate and the minimum row height for a short divider label.
pub(super) fn divider_min_height(metrics: &ConversationMetrics) -> f32 {
    (metrics.body_line_height + 6.0 * metrics.zoom).max(20.0 * metrics.zoom)
}

fn paint_divider_rules(ui: &Ui, rect: Rect, label_rect: Rect, zoom: f32) {
    let gap = 10.0 * zoom;
    let center_y = rect.center().y;

    let stroke = Stroke::new((1.0 * zoom).max(0.75), ConversationMetrics::quote_bar_color());
    let left_end = (label_rect.left() - gap).max(rect.min.x);
    if left_end > rect.min.x + 2.0 {
        ui.painter()
            .line_segment([pos2(rect.min.x, center_y), pos2(left_end, center_y)], stroke);
    }
    let right_start = (label_rect.right() + gap).min(rect.max.x);
    if rect.max.x > right_start + 2.0 {
        ui.painter()
            .line_segment([pos2(right_start, center_y), pos2(rect.max.x, center_y)], stroke);
    }
}

/// Paint in the existing gap. This is outside the document, so it cannot
/// become a search hit or the session floor of a real /clear.
pub(super) fn paint_screen_break(ui: &Ui, rect: Rect, metrics: &ConversationMetrics) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let font = egui::FontId::proportional((11.5 * metrics.zoom).max(8.5));
    let color = theme::FG_SOFT();
    let label = ui.painter().layout_no_wrap("Screen cleared".into(), font, color);
    if label.size().x <= rect.width() && label.size().y <= rect.height() {
        let label_rect = Rect::from_center_size(rect.center(), label.size());
        paint_divider_rules(ui, rect, label_rect, metrics.zoom);
        ui.painter().galley(label_rect.min, label, color);
    } else {
        ui.painter().hline(
            rect.x_range(),
            rect.center().y,
            Stroke::new(1.0, ConversationMetrics::quote_bar_color()),
        );
    }
}

fn render_divider(ui: &mut Ui, label: &str, ctx: &mut BlockRenderCtx<'_, '_, '_>) {
    let font = egui::FontId::proportional((11.5 * ctx.metrics.zoom).max(8.5));
    let label_color = theme::FG_SOFT();
    let gap = 10.0 * ctx.metrics.zoom;
    let max_label_width = (ctx.column_width - gap * 2.0 - 24.0 * ctx.metrics.zoom).max(40.0);
    let cached = ctx.pool.next_or_layout(ui, || {
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = max_label_width;
        job.append(
            label,
            0.0,
            egui::TextFormat {
                font_id: font,
                color: label_color,
                ..Default::default()
            },
        );
        (job, Vec::new())
    });
    let height = divider_min_height(ctx.metrics).max(cached.galley.size().y);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ctx.column_width, height), Sense::hover());
    let label_rect = Rect::from_center_size(rect.center(), cached.galley.size());
    paint_divider_rules(ui, rect, label_rect, ctx.metrics.zoom);
    // Count even a clipped label. A painted count of zero would hide the worker's match.
    paint_galley_with_find(
        ui,
        &cached.galley,
        horizon_core::FindRole::DIVIDER_LABEL,
        HorizontalReveal::None,
        ctx.find.as_deref_mut(),
        |ui| {
            if ui.is_rect_visible(label_rect) {
                ui.painter().galley(label_rect.min, cached.galley.clone(), label_color);
            }
            (label_rect, ())
        },
    );
}

fn render_person_block(ui: &mut Ui, nodes: &[Node], ctx: &mut BlockRenderCtx<'_, '_, '_>) {
    let (margin, inner_max_width) = person_bubble_horizontal_metrics(ctx.column_width, ctx.metrics);
    let node_layout = NodeLayoutCtx {
        wrap_width: inner_max_width,
        text_color: theme::FG(),
        line_height: ctx.metrics.person_line_height,
        indent: 0.0,
        marker_width: 0.0,
        depth: 0,
        allow_lane_rows: false,
        find_role: horizon_core::FindRole::Person,
    };

    let only_text_nodes = nodes
        .iter()
        .all(|node| matches!(node, Node::Paragraph(_) | Node::Heading { .. }));

    let frame = Frame::new()
        .fill(ConversationMetrics::person_bubble_fill())
        .corner_radius(ctx.metrics.bubble_corner_radius())
        .inner_margin(margin);

    if only_text_nodes {
        if let Some(hit_width) = ctx.pool.hit_remaining_max_width() {
            let content_width = hit_width.min(inner_max_width);
            paint_person_bubble_frame(ui, frame, only_text_nodes, content_width, nodes, node_layout, ctx);
        } else {
            let start_idx = ctx.pool.miss_len();
            preshape_person_text_nodes(ui, nodes, node_layout, ctx);
            let shaped = ctx.pool.miss_slice_from(start_idx).unwrap_or(&[]);
            let content_width = shaped
                .iter()
                .map(|entry| entry.galley.size().x)
                .fold(0.0_f32, f32::max)
                .min(inner_max_width);
            let mut hit_pool = GalleyPool::hit(shaped);
            let mut replay_ctx = BlockRenderCtx {
                block_id: ctx.block_id,
                column_width: ctx.column_width,
                metrics: ctx.metrics,
                tool_expanded: ctx.tool_expanded,
                lane_rows: ctx.lane_rows,
                pool: &mut hit_pool,
                embed_painter: ctx.embed_painter,
                actions: ctx.actions,
                find: ctx.find.as_deref_mut(),
            };
            paint_person_bubble_frame(
                ui,
                frame,
                only_text_nodes,
                content_width,
                nodes,
                node_layout,
                &mut replay_ctx,
            );
        }
    } else {
        paint_person_bubble_frame(ui, frame, only_text_nodes, inner_max_width, nodes, node_layout, ctx);
    }
}

fn paint_person_bubble_frame(
    ui: &mut Ui,
    mut frame: Frame,
    only_text_nodes: bool,
    mut content_width: f32,
    nodes: &[Node],
    node_layout: NodeLayoutCtx,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
) {
    let bubble_width = (content_width + frame.inner_margin.sum().x).min(ctx.column_width);
    // Selection tracks the pointer only inside a label's response. Include the
    // right padding in that response without changing wrapping or link targets.
    let layout = if only_text_nodes {
        content_width += f32::from(frame.inner_margin.right);
        frame.inner_margin.right = 0;
        Layout::top_down_justified(Align::Min)
    } else {
        Layout::top_down(Align::Min)
    };
    let left_space = (ctx.column_width - bubble_width).max(0.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        if left_space > 0.0 {
            ui.add_space(left_space);
        }
        frame.show(ui, |ui| {
            ui.set_width(content_width);
            ui.with_layout(layout, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(0.0, ctx.metrics.node_gap);
                render_nodes(ui, nodes, node_layout, ctx);
            });
        });
    });
}

fn preshape_person_text_nodes(ui: &Ui, nodes: &[Node], layout: NodeLayoutCtx, ctx: &mut BlockRenderCtx<'_, '_, '_>) {
    let body_font = ctx.metrics.body_font();
    for node in nodes {
        match node {
            Node::Paragraph(inlines) => {
                if count_inline_newlines(inlines) > PARAGRAPH_CHUNK_LINES {
                    let chunks = split_inlines_into_line_chunks(inlines, PARAGRAPH_CHUNK_LINES);
                    let start_idx = ctx.pool.miss_len();
                    for chunk in &chunks {
                        let _ = shape_paragraph_chunk(ui, chunk, &body_font, layout, ctx, false);
                    }
                    ctx.pool.set_chunk_count_at(start_idx, chunks.len());
                } else {
                    let _ = shape_paragraph_chunk(ui, inlines, &body_font, layout, ctx, true);
                }
            }
            Node::Heading { level, text } => {
                let _ = shape_heading(ui, *level, text, layout, ctx);
            }
            _ => {}
        }
    }
}

fn render_agent_block(ui: &mut Ui, nodes: &[Node], ctx: &mut BlockRenderCtx<'_, '_, '_>) {
    // A drag can start or end after the last glyph. Give the label the
    // column width for selection while keeping its pre-shaped text.
    ui.with_layout(Layout::top_down_justified(Align::Min), |ui| {
        ui.set_width(ctx.column_width);
        ui.spacing_mut().item_spacing = Vec2::new(0.0, ctx.metrics.node_gap);
        render_nodes(
            ui,
            nodes,
            NodeLayoutCtx {
                wrap_width: ctx.column_width,
                text_color: theme::FG(),
                line_height: ctx.metrics.body_line_height,
                indent: 0.0,
                marker_width: 0.0,
                depth: 0,
                allow_lane_rows: ctx.lane_rows,
                find_role: horizon_core::FindRole::Agent,
            },
            ctx,
        );
    });
}

#[derive(Clone, Copy)]
struct NodeLayoutCtx {
    wrap_width: f32,
    text_color: egui::Color32,
    line_height: f32,
    indent: f32,
    marker_width: f32,
    depth: usize,
    allow_lane_rows: bool,
    find_role: horizon_core::FindRole,
}

fn render_nodes(ui: &mut Ui, nodes: &[Node], layout: NodeLayoutCtx, ctx: &mut BlockRenderCtx<'_, '_, '_>) {
    if !can_render_nodes(layout.depth) {
        return;
    }

    for (idx, node) in nodes.iter().enumerate() {
        match node {
            Node::Paragraph(inlines) => {
                if layout.allow_lane_rows && layout.depth == 0 && is_lane_row_candidate(nodes, idx) {
                    render_lane_row_candidate(ui, nodes, idx, inlines, layout.wrap_width, ctx);
                } else {
                    render_paragraph(ui, inlines, layout, ctx);
                }
            }
            Node::Heading { level, text } => {
                if idx > 0 {
                    ui.add_space(ctx.metrics.heading_space_above(*level));
                }
                render_heading(ui, *level, text, layout, ctx);
            }
            Node::List { ordered, start, items } => {
                render_list(ui, *ordered, *start, items, layout, ctx);
            }
            Node::Quote(children) => {
                render_quote(ui, children, layout, ctx);
            }
            Node::Code { language, text, tokens } => {
                render_code_block(
                    ui,
                    ctx.block_id,
                    idx,
                    language.as_deref(),
                    text,
                    tokens,
                    layout.wrap_width,
                    layout.indent,
                    layout.marker_width,
                    ctx.metrics,
                    ctx.pool,
                    ctx.actions,
                    ctx.find.as_deref_mut(),
                );
            }
            Node::Table { head, rows } => {
                render_table(
                    ui,
                    ctx.block_id,
                    idx,
                    head,
                    rows,
                    layout.wrap_width,
                    ctx.metrics,
                    ctx.pool,
                    ctx.actions,
                    layout.find_role,
                    ctx.find.as_deref_mut(),
                );
            }
            Node::Embed(embed) => {
                let action = if let Some(row_state) = ctx.embed_painter.sent_file_row_state(embed) {
                    super::embed_download::paint_sent_file_row(
                        ui,
                        ctx.block_id,
                        embed,
                        &row_state,
                        layout.wrap_width,
                        ctx.metrics,
                    )
                } else {
                    ctx.embed_painter
                        .paint_embed(ui, ctx.block_id, embed, layout.wrap_width, ctx.metrics)
                };
                if let Some(action) = action {
                    ctx.actions.push(action);
                }
            }
        }
    }
}

fn render_paragraph(
    ui: &mut Ui,
    inlines: &[horizon_conversation::Inline],
    layout: NodeLayoutCtx,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
) {
    if let Some(chunk_count) = ctx.pool.peek_hit_chunk_count() {
        if chunk_count > 1 {
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                for _ in 0..chunk_count {
                    if let Some(cached) = ctx.pool.next_hit_galley() {
                        let (_, clicked) =
                            paint_selectable_galley_with_find(ui, &cached, layout.find_role, ctx.find.as_deref_mut());
                        if let Some(url) = clicked {
                            ctx.actions.push(ConversationAction::LinkClicked(url));
                        }
                    }
                }
            });
        } else if let Some(cached) = ctx.pool.next_hit_galley() {
            let (_, clicked) =
                paint_selectable_galley_with_find(ui, &cached, layout.find_role, ctx.find.as_deref_mut());
            if let Some(url) = clicked {
                ctx.actions.push(ConversationAction::LinkClicked(url));
            }
        }
        return;
    }

    let font = ctx.metrics.body_font();
    if count_inline_newlines(inlines) > PARAGRAPH_CHUNK_LINES {
        let chunks = split_inlines_into_line_chunks(inlines, PARAGRAPH_CHUNK_LINES);
        let start_idx = ctx.pool.miss_len();
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            for chunk in &chunks {
                render_paragraph_chunk(ui, chunk, &font, layout, ctx, false);
            }
        });
        ctx.pool.set_chunk_count_at(start_idx, chunks.len());
    } else {
        render_paragraph_chunk(ui, inlines, &font, layout, ctx, true);
    }
}

fn shape_paragraph_chunk(
    ui: &Ui,
    inlines: &[horizon_conversation::Inline],
    font: &egui::FontId,
    layout: NodeLayoutCtx,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
    whole_paragraph: bool,
) -> super::cache::CachedTextGalley {
    let complete = whole_paragraph && layout.depth == 0;
    let pixels_per_point = ui.ctx().pixels_per_point();
    ctx.pool.next_or_layout_keyed(
        ui,
        || {
            LayoutInputs::from_params(LayoutKeyParams {
                tag: TAG_PARAGRAPH,
                content_hash: hash_inline_slice(TAG_PARAGRAPH, inlines),
                wrap_width: layout.wrap_width,
                font,
                line_height: layout.line_height,
                text_color: layout.text_color,
                bg_color: theme::PANEL_BG_ALT(),
                theme: ctx.metrics.theme,
                zoom: ctx.metrics.zoom,
                pixels_per_point,
                indent: layout.indent,
                marker_width: layout.marker_width,
                style_flags: weight_style_bits(Weight::Regular) | address_style_bits(layout.find_role, complete),
            })
        },
        || {
            let job = build_inlines_job(
                inlines,
                font,
                layout.text_color,
                Weight::Regular,
                layout.line_height,
                layout.wrap_width,
                ctx.metrics,
            );
            with_reply_addresses(job, inlines, layout.find_role, complete)
        },
    )
}

fn render_paragraph_chunk(
    ui: &mut Ui,
    inlines: &[horizon_conversation::Inline],
    font: &egui::FontId,
    layout: NodeLayoutCtx,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
    whole_paragraph: bool,
) {
    let cached = shape_paragraph_chunk(ui, inlines, font, layout, ctx, whole_paragraph);
    let (_, clicked) = paint_selectable_galley_with_find(ui, &cached, layout.find_role, ctx.find.as_deref_mut());
    if let Some(url) = clicked {
        ctx.actions.push(ConversationAction::LinkClicked(url));
    }
}

fn shape_heading(
    ui: &Ui,
    level: u8,
    text: &[horizon_conversation::Inline],
    layout: NodeLayoutCtx,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
) -> super::cache::CachedTextGalley {
    let font = ctx.metrics.heading_font(level);
    let color = ConversationMetrics::heading_color(level);
    let weight = if level <= 3 { Weight::Bold } else { Weight::Semibold };
    let heading_lh = ctx.metrics.heading_line_height(level);
    let pixels_per_point = ui.ctx().pixels_per_point();
    ctx.pool.next_or_layout_keyed(
        ui,
        || {
            LayoutInputs::from_params(LayoutKeyParams {
                tag: TAG_HEADING,
                content_hash: hash_inline_slice(TAG_HEADING, text),
                wrap_width: layout.wrap_width,
                font: &font,
                line_height: heading_lh,
                text_color: color,
                bg_color: theme::PANEL_BG_ALT(),
                theme: ctx.metrics.theme,
                zoom: ctx.metrics.zoom,
                pixels_per_point,
                indent: layout.indent,
                marker_width: layout.marker_width,
                style_flags: weight_style_bits(weight)
                    | heading_level_style_bits(level)
                    | address_style_bits(layout.find_role, false),
            })
        },
        || {
            let job = build_inlines_job(text, &font, color, weight, heading_lh, layout.wrap_width, ctx.metrics);
            with_reply_addresses(job, text, layout.find_role, false)
        },
    )
}

fn render_heading(
    ui: &mut Ui,
    level: u8,
    text: &[horizon_conversation::Inline],
    layout: NodeLayoutCtx,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
) {
    let cached = shape_heading(ui, level, text, layout, ctx);
    let (_, clicked) = paint_selectable_galley_with_find(ui, &cached, layout.find_role, ctx.find.as_deref_mut());
    if let Some(url) = clicked {
        ctx.actions.push(ConversationAction::LinkClicked(url));
    }
}
fn render_list(
    ui: &mut Ui,
    ordered: bool,
    start: u64,
    items: &[ListItem],
    layout: NodeLayoutCtx,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
) {
    if !can_descend_container(layout.depth) {
        return;
    }

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(0.0, ctx.metrics.list_item_gap);
        let ordered_marker_col = list_ordered_marker_col_width(
            ui,
            ListMarkerInputs {
                ordered,
                start,
                item_count: items.len(),
                wrap_width: layout.wrap_width,
                indent: layout.indent,
            },
            ctx.metrics,
            Some(ctx.pool),
        );
        let marker_gap = ORDERED_MARKER_GAP * ctx.metrics.zoom;
        for (i, item) in items.iter().enumerate() {
            let marker_col = list_item_marker_col_width(item, ordered, ordered_marker_col, ctx.metrics);
            let item_wrap = list_item_wrap_width(layout.wrap_width, marker_col);

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let (marker_rect, _) =
                    ui.allocate_exact_size(Vec2::new(marker_col, layout.line_height), Sense::hover());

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
                    paint_list_marker(
                        ui,
                        marker_rect,
                        ordered,
                        start.saturating_add(i as u64),
                        marker_col,
                        marker_gap,
                        layout,
                        ctx,
                    );
                }

                ui.vertical(|ui| {
                    ui.set_width(item_wrap);
                    ui.spacing_mut().item_spacing = Vec2::new(0.0, ctx.metrics.list_item_gap);
                    render_nodes(
                        ui,
                        &item.nodes,
                        NodeLayoutCtx {
                            wrap_width: item_wrap,
                            text_color: layout.text_color,
                            line_height: layout.line_height,
                            indent: layout.indent + marker_col,
                            marker_width: marker_col,
                            depth: layout.depth + 1,
                            allow_lane_rows: false,
                            find_role: layout.find_role,
                        },
                        ctx,
                    );
                });
            });
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_list_marker(
    ui: &Ui,
    marker_rect: Rect,
    ordered: bool,
    ordered_num: u64,
    marker_col: f32,
    marker_gap: f32,
    layout: NodeLayoutCtx,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
) {
    let font = ctx.metrics.body_font();
    let marker_color = muted_text(ctx.metrics.theme);
    let pixels_per_point = ui.ctx().pixels_per_point();
    let cached_marker = ctx.pool.next_or_layout_keyed(
        ui,
        || {
            let (marker_tag, marker_content_hash, marker_flags) = if ordered {
                (
                    TAG_LIST_MARKER_ORDERED,
                    hash_tagged_u64(TAG_LIST_MARKER_ORDERED, ordered_num),
                    STYLE_FLAG_ORDERED_LIST | list_depth_style_bits(layout.depth),
                )
            } else {
                let bullet = match layout.depth % 3 {
                    0 => "•",
                    1 => "◦",
                    _ => "▪",
                };
                (
                    TAG_LIST_MARKER_UNORDERED,
                    hash_tagged_str(TAG_LIST_MARKER_UNORDERED, bullet),
                    list_depth_style_bits(layout.depth),
                )
            };
            LayoutInputs::from_params(LayoutKeyParams {
                tag: marker_tag,
                content_hash: marker_content_hash,
                wrap_width: f32::INFINITY,
                font: &font,
                line_height: 0.0,
                text_color: marker_color,
                bg_color: egui::Color32::TRANSPARENT,
                theme: ctx.metrics.theme,
                zoom: ctx.metrics.zoom,
                pixels_per_point,
                indent: layout.indent,
                marker_width: marker_col,
                style_flags: marker_flags,
            })
        },
        || {
            let marker = if ordered {
                format!("{ordered_num}.")
            } else {
                match layout.depth % 3 {
                    0 => "•".to_owned(),
                    1 => "◦".to_owned(),
                    _ => "▪".to_owned(),
                }
            };
            let job =
                egui::text::LayoutJob::single_section(marker, egui::TextFormat::simple(font.clone(), marker_color));
            (job, Vec::new())
        },
    );
    let galley = cached_marker.galley;
    let pos = pos2(
        marker_rect.min.x + (marker_col - galley.size().x - marker_gap).max(0.0),
        marker_rect.min.y + (layout.line_height - galley.size().y) * 0.5,
    );
    ui.painter().galley(pos, galley, marker_color);
}

/// Clear gap between an ordered or unordered list marker and the item body, in unscaled points.
pub(super) const ORDERED_MARKER_GAP: f32 = 6.0;

#[must_use]
const fn decimal_digits(mut value: u64) -> usize {
    let mut digits = 1usize;
    while value >= 10 {
        value /= 10;
        digits += 1;
    }
    digits
}

#[must_use]
const fn ordered_marker_max_num(start: u64, item_count: usize) -> u64 {
    start.saturating_add(item_count.saturating_sub(1) as u64)
}

fn ordered_marker_job(text: String, font: egui::FontId, color: egui::Color32) -> egui::text::LayoutJob {
    egui::text::LayoutJob::single_section(text, egui::TextFormat::simple(font, color))
}

#[must_use]
fn clamp_ordered_marker_col_width(max_glyph_width: f32, wrap_width: f32, metrics: &ConversationMetrics) -> f32 {
    let needed = max_glyph_width + ORDERED_MARKER_GAP * metrics.zoom;
    let cap = (wrap_width * 0.4).max(metrics.list_indent);
    needed.max(metrics.list_indent).min(cap)
}

fn measure_ordered_marker_glyph_width_cached(
    ui: &Ui,
    max_num: u64,
    digits: usize,
    indent: f32,
    metrics: &ConversationMetrics,
    pool: &mut GalleyPool<'_>,
) -> f32 {
    let font = metrics.body_font();
    let marker_color = muted_text(metrics.theme);
    let pixels_per_point = ui.ctx().pixels_per_point();
    let max_g = pool.next_or_layout_keyed(
        ui,
        || {
            LayoutInputs::from_params(LayoutKeyParams {
                tag: TAG_ORDERED_MARKER_MAX,
                content_hash: hash_tagged_u64(TAG_ORDERED_MARKER_MAX, max_num),
                wrap_width: f32::INFINITY,
                font: &font,
                line_height: 0.0,
                text_color: marker_color,
                bg_color: egui::Color32::TRANSPARENT,
                theme: metrics.theme,
                zoom: metrics.zoom,
                pixels_per_point,
                indent,
                marker_width: 0.0,
                style_flags: STYLE_FLAG_ORDERED_LIST,
            })
        },
        || {
            (
                ordered_marker_job(format!("{max_num}."), font.clone(), marker_color),
                Vec::new(),
            )
        },
    );
    let zero_g = pool.next_or_layout_keyed(
        ui,
        || {
            LayoutInputs::from_params(LayoutKeyParams {
                tag: TAG_ORDERED_MARKER_ZERO,
                content_hash: hash_tagged_u64(TAG_ORDERED_MARKER_ZERO, digits as u64),
                wrap_width: f32::INFINITY,
                font: &font,
                line_height: 0.0,
                text_color: marker_color,
                bg_color: egui::Color32::TRANSPARENT,
                theme: metrics.theme,
                zoom: metrics.zoom,
                pixels_per_point,
                indent,
                marker_width: 0.0,
                style_flags: STYLE_FLAG_ORDERED_LIST,
            })
        },
        || {
            (
                ordered_marker_job(format!("{}.", "0".repeat(digits)), font.clone(), marker_color),
                Vec::new(),
            )
        },
    );
    max_g.galley.size().x.max(zero_g.galley.size().x)
}

/// Compute a uniform marker column width for a [`Node::List`], using `pool`
/// when painting to reuse or populate cached marker galleys, or shaping the
/// same marker jobs directly when probing without a galley pool.
pub(super) fn list_ordered_marker_col_width(
    ui: &Ui,
    inputs: ListMarkerInputs,
    metrics: &ConversationMetrics,
    pool: Option<&mut GalleyPool<'_>>,
) -> f32 {
    if !inputs.ordered {
        return metrics.list_indent;
    }
    let max_num = ordered_marker_max_num(inputs.start, inputs.item_count);
    let digits = decimal_digits(max_num);
    let max_width = if let Some(pool) = pool {
        measure_ordered_marker_glyph_width_cached(ui, max_num, digits, inputs.indent, metrics, pool)
    } else {
        let font = metrics.body_font();
        let marker_color = muted_text(metrics.theme);
        let max_g = ui
            .painter()
            .layout_job(ordered_marker_job(format!("{max_num}."), font.clone(), marker_color));
        let zero_g = ui.painter().layout_job(ordered_marker_job(
            format!("{}.", "0".repeat(digits)),
            font,
            marker_color,
        ));
        max_g.size().x.max(zero_g.size().x)
    };
    clamp_ordered_marker_col_width(max_width, inputs.wrap_width, metrics)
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
    list_ordered_marker_col_width(
        ui,
        ListMarkerInputs {
            ordered: true,
            start,
            item_count,
            wrap_width,
            indent: 0.0,
        },
        metrics,
        None,
    )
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

fn render_quote(ui: &mut Ui, children: &[Node], layout: NodeLayoutCtx, ctx: &mut BlockRenderCtx<'_, '_, '_>) {
    if !can_descend_container(layout.depth) {
        return;
    }
    let (indent, inner_width) = quote_horizontal_metrics(layout.wrap_width, ctx.metrics);

    let response = ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.add_space(indent);
        ui.vertical(|ui| {
            ui.set_width(inner_width);
            ui.spacing_mut().item_spacing = Vec2::new(0.0, ctx.metrics.node_gap * 0.7);
            render_nodes(
                ui,
                children,
                NodeLayoutCtx {
                    wrap_width: inner_width,
                    text_color: theme::FG_SOFT(),
                    line_height: layout.line_height,
                    indent: layout.indent + indent,
                    marker_width: 0.0,
                    depth: layout.depth + 1,
                    allow_lane_rows: false,
                    find_role: layout.find_role,
                },
                ctx,
            );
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
