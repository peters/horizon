use horizon_conversation::{BlockBody, Node};

use super::super::style::ConversationMetrics;

/// Fast, zero-allocation height heuristic for blocks not yet scrolled into view.
pub(super) fn estimate_block_height(body: &BlockBody, metrics: &ConversationMetrics) -> f32 {
    match body {
        BlockBody::Person(nodes) => {
            (estimate_nodes_height(nodes, metrics) + 24.0 * metrics.zoom).max(44.0 * metrics.zoom)
        }
        BlockBody::Agent(nodes) => estimate_nodes_height(nodes, metrics).max(metrics.body_line_height),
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

fn estimate_nodes_height(nodes: &[Node], metrics: &ConversationMetrics) -> f32 {
    let mut total = 0.0_f32;
    for (idx, node) in nodes.iter().enumerate() {
        if idx > 0 {
            total += metrics.node_gap;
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
            Node::List { items, .. } => {
                #[allow(clippy::cast_precision_loss)]
                {
                    (items.len().max(1) as f32) * (metrics.body_line_height + metrics.list_item_gap)
                }
            }
            Node::Quote(children) => estimate_nodes_height(children, metrics).max(metrics.body_line_height),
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
            Node::Embed(embed) => {
                metrics.embed_placeholder_height(embed.width, embed.height, metrics.max_column_width)
                    + 28.0 * metrics.zoom
            }
        };
    }
    total
}
