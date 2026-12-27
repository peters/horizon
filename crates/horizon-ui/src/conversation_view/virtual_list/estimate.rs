use horizon_conversation::{AssetRef, BlockBody, EmbedKind, Node};
use horizon_core::picture::valid_picture_dims;

use super::super::blocks::{
    block_node_root, can_descend_container, can_render_nodes, list_item_marker_col_width, list_item_wrap_width,
    quote_horizontal_metrics,
};
use super::super::divider::divider_min_height;
use super::super::embed::image_embed_total_height;
use super::super::style::{ConversationMetrics, PROSE_CHAR_EM};
use super::super::unfound_guess::{is_unfound_guess_node, only_unfound_guesses};
use super::BlockSlot;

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
            if only_unfound_guesses(body, known_image_size).is_some() {
                return 0.0;
            }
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
        BlockBody::Divider(_) | BlockBody::QuestionsWaiting(_) => divider_min_height(body, metrics),
    }
}

/// The height of a block whose content changed, before it is measured.
///
/// `last` is the slot of the block before the change. A reply that grows keeps
/// most of its content, so the error of the estimate for the last content is the
/// best correction of `estimate` for the new content. Without it, one more word
/// under a long reply can look like the loss of many lines.
pub(super) fn height_after_change(last: Option<&BlockSlot>, estimate: f32) -> f32 {
    match last {
        Some(slot) if slot.measured && slot.height > 0.0 && slot.estimate > 0.0 => {
            slot.height * (estimate / slot.estimate)
        }
        _ => estimate,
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
    let shown = nodes
        .iter()
        .filter(|node| !is_unfound_guess_node(node, known_image_size));
    for (idx, node) in shown.enumerate() {
        if idx > 0 {
            total += item_gap;
        }
        total += match node {
            Node::Paragraph(inlines) => {
                let bytes: usize = inlines.iter().map(|i| i.text.len()).sum();
                let effective_wrap = if wrap_width.is_finite() {
                    wrap_width.max(metrics.body_size)
                } else {
                    metrics.body_size
                };
                #[allow(clippy::cast_precision_loss)]
                let lines = ((bytes as f32) * PROSE_CHAR_EM * metrics.body_size / effective_wrap)
                    .ceil()
                    .clamp(1.0, 24.0);
                lines * metrics.body_line_height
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
                let lines = text.lines().count().max(1);
                #[allow(clippy::cast_precision_loss)]
                {
                    metrics.code_header_height + 20.0 * metrics.zoom + (lines as f32) * metrics.code_line_height
                }
            }
            Node::Table { rows, .. } => {
                #[allow(clippy::cast_precision_loss)]
                {
                    ((rows.len() + 1) as f32) * (metrics.table_text_size * 1.4 + metrics.table_cell_pad_y * 2.0)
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

#[cfg(test)]
mod tests {
    use egui::Color32;
    use horizon_conversation::{BlockBody, BlockId, Inline, InlineStyle, Node};

    use super::super::BlockSlot;
    use super::{estimate_block_height, estimate_nodes_height, height_after_change};
    use crate::conversation_view::inline::build_inlines_job;
    use crate::conversation_view::style::ConversationMetrics;
    use crate::conversation_view::tests::test_ctx;
    use crate::theme::ResolvedTheme;
    use crate::typeface::Weight;

    const PROSE_SAMPLE_EN: &str = "The reader keeps the place where a person stopped, so a long answer can be read in parts. When the panel \
gets wider the text grows by one point at a time, and the column stays in the middle of the panel. A line \
that is too long makes the eye lose the start of the next line, and a line that is too short breaks the \
sentence into pieces. Most books settle between sixty and seventy five characters, and a screen can take a \
few more because the reader sits closer and the letters are larger than in print. Code is a different case, \
because a line of code must not wrap at all, and eighty columns is the width that most projects agree on. \
I changed the resize path so that the first visible block stays where it is when the text size changes. \
The tests cover three cases: a narrow panel, a panel that crosses each threshold, and a very wide panel \
that keeps the same layout. Nothing in the terminal or the composer was touched, and the cache key did not \
change. The next step is to run the same check on macOS and to record a short clip of the drag for the \
pull request, after which the branch is ready for review. Found it in reflow() and logged it in the test \
report for visual rows, so wrapped text got new IDs; see the reflow notes for the full trace. Soft-wrapped \
rows must join into one logical line before hashing so the block ID never depends on column width.";

    const PROSE_SAMPLE_NO: &str = "Leseren husker stedet der en person stoppet, slik at et langt svar kan leses i flere omganger. Når panelet \
blir bredere, vokser teksten ett punkt om gangen, og spalten blir stående midt i panelet. En linje som er \
for lang gjør at øyet mister starten på neste linje, og en linje som er for kort deler setningen i biter. \
De fleste bøker ligger mellom seksti og syttifem tegn, og en skjerm tåler noen flere fordi leseren sitter \
nærmere og bokstavene er større enn på trykk. Kode er noe annet, fordi en kodelinje ikke skal brytes i det \
hele tatt, og åtti kolonner er bredden de fleste prosjekter er enige om. Jeg endret koden slik at den første \
synlige blokken blir stående når tekststørrelsen endres, og prøvde det i tre bredder.";

    fn paragraph_block(text: &str) -> BlockBody {
        BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
            text: text.to_owned(),
            style: InlineStyle::NONE,
            link: None,
        }])])
    }

    fn person_paragraph_block(text: &str) -> BlockBody {
        BlockBody::Person(vec![Node::Paragraph(vec![Inline {
            text: text.to_owned(),
            style: InlineStyle::NONE,
            link: None,
        }])])
    }

    fn cut_at_word_boundary(sample: &str, max_bytes: usize) -> &str {
        if sample.len() <= max_bytes {
            return sample;
        }
        let mut end = max_bytes;
        while end > 0 && !sample.is_char_boundary(end) {
            end -= 1;
        }
        if let Some(space) = sample[..end].rfind(' ')
            && space > 0
        {
            return &sample[..space];
        }
        &sample[..end]
    }

    #[test]
    fn paragraph_222_bytes_estimates_3_lines_in_40_em_column_and_4_in_narrow_view() {
        let text = "a".repeat(222);
        assert_eq!(text.len(), 222);
        let agent = paragraph_block(&text);
        let person = person_paragraph_block(&text);

        for (view_width, expected_body) in [(660.0_f32, 15.0_f32), (700.0, 16.0), (740.0, 17.0), (936.0, 18.0)] {
            let metrics = ConversationMetrics::for_view(view_width, 1.0, ResolvedTheme::Dark);
            assert_eq!(metrics.body_size, expected_body, "view_width={view_width}");
            let column = 40.0 * expected_body;

            let agent_height = estimate_block_height(&agent, column, &metrics, &|_| None);
            let agent_lines = agent_height / metrics.body_line_height;
            assert!(
                (agent_lines - 3.0).abs() < 1e-4,
                "view_width={view_width} (body={expected_body}): expected 3 lines, got {agent_lines}"
            );

            let person_height = estimate_block_height(&person, column, &metrics, &|_| None);
            let pad_y = f32::from(metrics.bubble_pad_y) * 2.0;
            let person_lines = (person_height - pad_y) / metrics.body_line_height;
            assert!(
                person_lines + 1e-4 >= agent_lines,
                "view_width={view_width}: person bubble ({person_lines} lines) should be at least agent ({agent_lines} lines)"
            );
        }

        let narrow_metrics = ConversationMetrics::for_view(476.0, 1.0, ResolvedTheme::Dark);
        assert_eq!(narrow_metrics.body_size, 15.0);
        assert_eq!(narrow_metrics.column_width, 431.0);
        let narrow_agent_height =
            estimate_block_height(&agent, narrow_metrics.column_width, &narrow_metrics, &|_| None);
        let narrow_agent_lines = narrow_agent_height / narrow_metrics.body_line_height;
        assert!(
            (narrow_agent_lines - 4.0).abs() < 1e-4,
            "view_width=476 (col=431, body=15): expected 4 lines, got {narrow_agent_lines}"
        );

        let narrow_person_height =
            estimate_block_height(&person, narrow_metrics.column_width, &narrow_metrics, &|_| None);
        let narrow_pad_y = f32::from(narrow_metrics.bubble_pad_y) * 2.0;
        let narrow_person_lines = (narrow_person_height - narrow_pad_y) / narrow_metrics.body_line_height;
        assert!(
            narrow_person_lines + 1e-4 >= narrow_agent_lines,
            "view_width=476: person bubble ({narrow_person_lines} lines) should be at least agent ({narrow_agent_lines} lines)"
        );
    }

    #[test]
    fn a_changed_block_keeps_the_error_of_its_last_estimate() {
        let slot = BlockSlot {
            id: BlockId::new(7),
            content_hash: 1,
            y_start: 0.0,
            height: 900.0,
            measured: true,
            estimate: 600.0,
            has_embed: false,
            embed_height_sum: 0.0,
        };
        for (estimate, expected) in [(600.0, 900.0), (620.0, 930.0), (60.0, 90.0)] {
            assert_eq!(
                height_after_change(Some(&slot), estimate),
                expected,
                "estimate {estimate}"
            );
        }
        let without_proof = [
            BlockSlot {
                measured: false,
                ..slot
            },
            BlockSlot { estimate: 0.0, ..slot },
            BlockSlot { height: 0.0, ..slot },
        ];
        for slot in &without_proof {
            assert_eq!(height_after_change(Some(slot), 620.0), 620.0, "{slot:?}");
        }
        assert_eq!(height_after_change(None, 620.0), 620.0);
    }

    #[test]
    fn paragraph_estimate_clamps_bounds_and_invalid_wrap_width() {
        let metrics = ConversationMetrics::for_view(936.0, 1.0, ResolvedTheme::Dark);
        let empty = vec![Node::Paragraph(vec![])];
        assert_eq!(
            estimate_nodes_height(&empty, metrics.column_width, 0, metrics.node_gap, &metrics, &|_| None),
            metrics.body_line_height
        );

        let huge = vec![Node::Paragraph(vec![Inline {
            text: "x".repeat(10_000),
            style: InlineStyle::NONE,
            link: None,
        }])];
        assert_eq!(
            estimate_nodes_height(&huge, metrics.column_width, 0, metrics.node_gap, &metrics, &|_| None),
            24.0 * metrics.body_line_height
        );

        let short = vec![Node::Paragraph(vec![Inline {
            text: "hello world".to_owned(),
            style: InlineStyle::NONE,
            link: None,
        }])];
        let at_one_em = estimate_nodes_height(&short, metrics.body_size, 0, metrics.node_gap, &metrics, &|_| None);
        for bad_wrap in [0.0_f32, -10.0, 1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                estimate_nodes_height(&short, bad_wrap, 0, metrics.node_gap, &metrics, &|_| None),
                at_one_em,
                "wrap_width={bad_wrap} should clamp to one em"
            );
        }
    }

    #[test]
    fn paragraph_estimate_matches_real_font_galleys_across_sizes_and_wraps() {
        let ctx = test_ctx();
        let target_lengths: [usize; 12] = [20, 60, 120, 200, 300, 420, 560, 700, 850, 1000, 1150, 1300];
        let no_extended = format!("{PROSE_SAMPLE_NO} {PROSE_SAMPLE_NO}");

        for (view_width, expected_body) in [(660.0_f32, 15.0_f32), (936.0_f32, 18.0_f32)] {
            let metrics = ConversationMetrics::for_view(view_width, 1.0, ResolvedTheme::Dark);
            assert_eq!(metrics.body_size, expected_body);
            let body_font = metrics.body_font();

            for (wrap_label, wrap_em) in [("40em", 40.0_f32), ("28.7em", 28.7_f32)] {
                let wrap_width = wrap_em * metrics.body_size;
                let mut comb_total = 0usize;
                let mut comb_exact = 0usize;

                for (lang, sample) in [("en", PROSE_SAMPLE_EN), ("no", no_extended.as_str())] {
                    let mut total_checked = 0usize;
                    let mut exact = 0usize;
                    let mut max_diff = 0usize;

                    for &len in &target_lengths {
                        let slice = cut_at_word_boundary(sample, len);
                        let inlines = vec![Inline {
                            text: slice.to_owned(),
                            style: InlineStyle::NONE,
                            link: None,
                        }];
                        let (job, _) = build_inlines_job(
                            &inlines,
                            &body_font,
                            Color32::WHITE,
                            Weight::Regular,
                            metrics.body_line_height,
                            wrap_width,
                            &metrics,
                        );
                        let galley = ctx.fonts_mut(|f| f.layout_job(job));
                        let actual_lines = galley.rows.len();
                        if actual_lines > 24 {
                            continue;
                        }

                        let nodes = vec![Node::Paragraph(inlines)];
                        let est_height =
                            estimate_nodes_height(&nodes, wrap_width, 0, metrics.node_gap, &metrics, &|_| None);
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        let est_lines = (est_height / metrics.body_line_height).round() as usize;

                        total_checked += 1;
                        comb_total += 1;
                        let diff = est_lines.abs_diff(actual_lines);
                        max_diff = max_diff.max(diff);
                        assert!(
                            diff <= 1,
                            "lang={lang} body={expected_body} wrap={wrap_label} len={} bytes: estimated {est_lines} lines vs actual {actual_lines} lines (diff={diff})",
                            slice.len()
                        );
                        if diff == 0 {
                            exact += 1;
                            comb_exact += 1;
                        }
                    }
                    if lang == "en" {
                        let exact_pct = (exact * 100) / total_checked;
                        assert!(
                            exact * 10 >= total_checked * 7,
                            "lang={lang} body={expected_body} wrap={wrap_label}: exact {exact}/{total_checked} ({exact_pct}%) < 70%"
                        );
                    }
                }
                let comb_pct = (comb_exact * 100) / comb_total;
                assert!(
                    comb_exact * 10 >= comb_total * 7,
                    "combined body={expected_body} wrap={wrap_label}: exact {comb_exact}/{comb_total} ({comb_pct}%) < 70%"
                );
            }
        }
    }
}
