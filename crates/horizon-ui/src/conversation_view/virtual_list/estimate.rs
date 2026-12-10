use horizon_conversation::{AssetRef, BlockBody, EmbedKind, Node};
use horizon_core::picture::valid_picture_dims;

use super::super::blocks::{
    block_node_root, can_descend_container, can_render_nodes, list_item_marker_col_width, list_item_wrap_width,
    quote_horizontal_metrics,
};
use super::super::embed::image_embed_total_height;
use super::super::style::ConversationMetrics;

/// Fast, zero-allocation height heuristic for blocks not yet scrolled into view.
///
/// Shares container width helpers from `blocks.rs` and the exact image embed
/// height formula from `embed.rs` so any picture whose dimensions are known
/// (from the document header or the image cache) estimates to the exact painted
/// pixel height at `column_width`.
pub(super) fn estimate_block_height(
    body: &BlockBody,
    column_width: f32,
    metrics: &ConversationMetrics,
    known_image_size: &impl Fn(&AssetRef) -> Option<[u32; 2]>,
) -> f32 {
    match body {
        BlockBody::Person(nodes) => {
            let wrap_width = block_node_root(body, column_width, metrics).map_or(column_width, |(_, w)| w);
            let pad_y = f32::from(metrics.bubble_pad_y) * 2.0;
            (estimate_nodes_height(nodes, wrap_width, 0, metrics.node_gap, metrics, known_image_size) + pad_y)
                .max(44.0 * metrics.zoom)
        }
        BlockBody::Agent(nodes) => {
            let wrap_width = block_node_root(body, column_width, metrics).map_or(column_width, |(_, w)| w);
            estimate_nodes_height(nodes, wrap_width, 0, metrics.node_gap, metrics, known_image_size)
                .max(metrics.body_line_height)
        }
        BlockBody::ToolRun(_) => metrics.tool_summary_height,
        BlockBody::Question(q) => {
            let header = 42.0 * metrics.zoom;
            #[allow(clippy::cast_precision_loss)]
            let opts = (q.options.len() as f32) * (metrics.question_option_min_height + 8.0 * metrics.zoom);
            header + opts
        }
        BlockBody::Divider(_) => (metrics.body_line_height + 6.0 * metrics.zoom).max(20.0 * metrics.zoom),
    }
}

fn estimate_nodes_height(
    nodes: &[Node],
    wrap_width: f32,
    depth: usize,
    item_gap: f32,
    metrics: &ConversationMetrics,
    known_image_size: &impl Fn(&AssetRef) -> Option<[u32; 2]>,
) -> f32 {
    if !can_render_nodes(depth) {
        return 0.0;
    }
    let mut total = 0.0_f32;
    for (idx, node) in nodes.iter().enumerate() {
        if idx > 0 {
            total += item_gap;
        }
        total += match node {
            Node::Paragraph(inlines) => {
                let chars: usize = inlines.iter().map(|i| i.text.len()).sum();
                let lines = (chars / 80).clamp(1, 24);
                #[allow(clippy::cast_precision_loss)]
                {
                    (lines as f32) * metrics.body_line_height
                }
            }
            Node::Heading { .. } => metrics.body_size * 1.6,
            Node::List { ordered, items, .. } => {
                if !can_descend_container(depth) {
                    0.0
                } else if items.is_empty() {
                    metrics.body_line_height + metrics.list_item_gap
                } else {
                    let mut list_h = 0.0_f32;
                    for (item_idx, item) in items.iter().enumerate() {
                        if item_idx > 0 {
                            list_h += metrics.list_item_gap;
                        }
                        let marker_col = list_item_marker_col_width(item, *ordered, metrics.list_indent, metrics);
                        let item_w = list_item_wrap_width(wrap_width, marker_col);
                        let item_h = estimate_nodes_height(
                            &item.nodes,
                            item_w,
                            depth + 1,
                            metrics.list_item_gap,
                            metrics,
                            known_image_size,
                        );
                        list_h += item_h.max(metrics.body_line_height);
                    }
                    list_h
                }
            }
            Node::Quote(children) => {
                if can_descend_container(depth) {
                    let (_, inner_w) = quote_horizontal_metrics(wrap_width, metrics);
                    estimate_nodes_height(
                        children,
                        inner_w,
                        depth + 1,
                        metrics.node_gap,
                        metrics,
                        known_image_size,
                    )
                    .max(metrics.body_line_height)
                } else {
                    0.0
                }
            }
            Node::Code { text, .. } => {
                let lines = text.lines().count().clamp(1, 40);
                #[allow(clippy::cast_precision_loss)]
                {
                    metrics.code_header_height + 20.0 * metrics.zoom + (lines as f32) * metrics.code_line_height
                }
            }
            Node::Table { rows, .. } => {
                #[allow(clippy::cast_precision_loss)]
                {
                    ((rows.len() + 1).min(40) as f32) * (metrics.table_text_size * 1.4 + metrics.table_cell_pad_y * 2.0)
                }
            }
            Node::Embed(embed) => match &embed.kind {
                EmbedKind::Image => {
                    let dims = known_image_size(&embed.asset).or_else(|| valid_picture_dims(embed.width, embed.height));
                    image_embed_total_height(dims, wrap_width, metrics)
                }
                EmbedKind::Other(_) => (metrics.body_line_height + 16.0 * metrics.zoom).max(32.0 * metrics.zoom),
            },
        };
    }
    total
}
