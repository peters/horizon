//! Table-driven embed-width probe convergence tests across every container kind
//! that can hold a [`Node::Embed`] (plus depth cutoffs at and beyond
//! [`MAX_RENDER_DEPTH`]) across zooms `1.0`, `1.5`, and `3.0`.

use std::fmt::Write as _;

use egui::{Pos2, RawInput, Rect, Ui, Vec2};
use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, DocumentLimits, Embed, EmbedKind, ListItem, Node, markdown,
};

use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

use super::super::premeasure::{OFFSET_EPSILON, measure_block_embed_heights};
use super::super::style::{ConversationMetrics, MAX_RENDER_DEPTH};
use super::super::tests::{plain, test_ctx};
use super::super::{
    ConversationAction, ConversationView, ConversationViewOptions, EmbedPainter, PlaceholderEmbedPainter,
};
use super::{SteppedClock, assert_idle_zero_repaints, capture_frame, make_doc};

/// Wide synthetic image dimensions whose scaled box height stays strictly
/// between `min_h = 64 * z` and `max_h = 420 * z` across zooms `1.0`, `1.5`,
/// and `3.0` so any width discrepancy changes the embed height well above
/// [`OFFSET_EPSILON`].
const WIDE_IMG_W: u32 = 2400;
const WIDE_IMG_H: u32 = 1320;

fn wide_embed(name: &str) -> Node {
    Node::Embed(Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new(name),
        width: WIDE_IMG_W,
        height: WIDE_IMG_H,
        fallback: format!("Wide {name}"),
    })
}

fn patch_wide_embed_dims(nodes: &mut [Node]) {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                embed.width = WIDE_IMG_W;
                embed.height = WIDE_IMG_H;
            }
            Node::Quote(children) => patch_wide_embed_dims(children),
            Node::List { items, .. } => {
                for item in items {
                    patch_wide_embed_dims(&mut item.nodes);
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
}

fn plain_item(nodes: Vec<Node>) -> ListItem {
    ListItem { task: None, nodes }
}

fn task_item(checked: bool, nodes: Vec<Node>) -> ListItem {
    ListItem {
        task: Some(checked),
        nodes,
    }
}

fn ordered_items_with_first_embed(count: usize, name: &str) -> Vec<ListItem> {
    let mut items = Vec::with_capacity(count);
    items.push(plain_item(vec![wide_embed(name)]));
    for idx in 2..=count {
        items.push(plain_item(vec![Node::Paragraph(vec![plain(&format!("Row {idx}"))])]));
    }
    items
}

fn wrap_nested_lists(depth: usize, leaf: Node) -> Node {
    let mut node = leaf;
    for level in (0..depth).rev() {
        let item = if level % 3 == 1 {
            task_item(false, vec![node])
        } else {
            plain_item(vec![node])
        };
        node = Node::List {
            ordered: level % 3 == 2,
            start: 1,
            items: vec![item],
        };
    }
    node
}

fn wrap_nested_quotes(depth: usize, leaf: Node) -> Node {
    let mut node = leaf;
    for _ in 0..depth {
        node = Node::Quote(vec![node]);
    }
    node
}

struct ContainerCase {
    name: &'static str,
    body: BlockBody,
    expected_painted_embeds: usize,
}

fn audit_container_cases() -> Vec<ContainerCase> {
    let mut cases = root_and_task_cases();
    cases.extend(ordered_list_cases());
    cases.extend(quote_and_nested_cases());
    cases.extend(depth_and_markdown_cases());
    cases
}

fn root_and_task_cases() -> Vec<ContainerCase> {
    vec![
        ContainerCase {
            name: "agent_top_level",
            body: BlockBody::Agent(vec![wide_embed("agent-top.png")]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "person_bubble",
            body: BlockBody::Person(vec![wide_embed("person-top.png")]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "person_bubble_with_task_item",
            body: BlockBody::Person(vec![Node::List {
                ordered: false,
                start: 1,
                items: vec![task_item(false, vec![wide_embed("person-task.png")])],
            }]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "person_bubble_with_ordered_10",
            body: BlockBody::Person(vec![Node::List {
                ordered: true,
                start: 1,
                items: ordered_items_with_first_embed(10, "person-ord10.png"),
            }]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "unordered_list_item",
            body: BlockBody::Agent(vec![Node::List {
                ordered: false,
                start: 1,
                items: vec![plain_item(vec![wide_embed("ul.png")])],
            }]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "task_item_unchecked",
            body: BlockBody::Agent(vec![Node::List {
                ordered: false,
                start: 1,
                items: vec![task_item(false, vec![wide_embed("task-unchecked.png")])],
            }]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "task_item_checked",
            body: BlockBody::Agent(vec![Node::List {
                ordered: false,
                start: 1,
                items: vec![task_item(true, vec![wide_embed("task-checked.png")])],
            }]),
            expected_painted_embeds: 1,
        },
    ]
}

fn ordered_list_cases() -> Vec<ContainerCase> {
    let mut mixed_ordered_items = Vec::with_capacity(10);
    mixed_ordered_items.push(task_item(false, vec![wide_embed("ord-task-1.png")]));
    mixed_ordered_items.push(plain_item(vec![wide_embed("ord-plain-2.png")]));
    for idx in 3..=10 {
        mixed_ordered_items.push(plain_item(vec![Node::Paragraph(vec![plain(&format!("Row {idx}"))])]));
    }

    vec![
        ContainerCase {
            name: "ordered_list_1_item",
            body: BlockBody::Agent(vec![Node::List {
                ordered: true,
                start: 1,
                items: ordered_items_with_first_embed(1, "ord1.png"),
            }]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "ordered_list_1_item_start_10",
            body: BlockBody::Agent(vec![Node::List {
                ordered: true,
                start: 10,
                items: ordered_items_with_first_embed(1, "ord1-start10.png"),
            }]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "ordered_list_10_items",
            body: BlockBody::Agent(vec![Node::List {
                ordered: true,
                start: 1,
                items: ordered_items_with_first_embed(10, "ord10.png"),
            }]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "ordered_list_100_items",
            body: BlockBody::Agent(vec![Node::List {
                ordered: true,
                start: 1,
                items: ordered_items_with_first_embed(100, "ord100.png"),
            }]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "ordered_list_mixed_task_and_plain",
            body: BlockBody::Agent(vec![Node::List {
                ordered: true,
                start: 1,
                items: mixed_ordered_items,
            }]),
            expected_painted_embeds: 2,
        },
    ]
}

fn quote_and_nested_cases() -> Vec<ContainerCase> {
    vec![
        ContainerCase {
            name: "block_quote",
            body: BlockBody::Agent(vec![Node::Quote(vec![wide_embed("quote.png")])]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "quote_inside_unordered_list",
            body: BlockBody::Agent(vec![Node::List {
                ordered: false,
                start: 1,
                items: vec![plain_item(vec![Node::Quote(vec![wide_embed("quote-in-ul.png")])])],
            }]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "quote_inside_task_list",
            body: BlockBody::Agent(vec![Node::List {
                ordered: false,
                start: 1,
                items: vec![task_item(
                    false,
                    vec![Node::Quote(vec![wide_embed("quote-in-task.png")])],
                )],
            }]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "quote_inside_ordered_10_list",
            body: BlockBody::Agent(vec![Node::List {
                ordered: true,
                start: 1,
                items: {
                    let mut items = Vec::with_capacity(10);
                    items.push(plain_item(vec![Node::Quote(vec![wide_embed("quote-in-ord10.png")])]));
                    for idx in 2..=10 {
                        items.push(plain_item(vec![Node::Paragraph(vec![plain(&format!("Row {idx}"))])]));
                    }
                    items
                },
            }]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "list_inside_quote_unordered",
            body: BlockBody::Agent(vec![Node::Quote(vec![Node::List {
                ordered: false,
                start: 1,
                items: vec![plain_item(vec![wide_embed("ul-in-quote.png")])],
            }])]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "list_inside_quote_task",
            body: BlockBody::Agent(vec![Node::Quote(vec![Node::List {
                ordered: false,
                start: 1,
                items: vec![task_item(false, vec![wide_embed("task-in-quote.png")])],
            }])]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "list_inside_quote_ordered_10",
            body: BlockBody::Agent(vec![Node::Quote(vec![Node::List {
                ordered: true,
                start: 1,
                items: ordered_items_with_first_embed(10, "ord10-in-quote.png"),
            }])]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "nested_lists_3_levels_mixed",
            body: BlockBody::Agent(vec![Node::List {
                ordered: true,
                start: 1,
                items: {
                    let mut outer = Vec::with_capacity(10);
                    outer.push(plain_item(vec![Node::List {
                        ordered: false,
                        start: 1,
                        items: vec![task_item(
                            false,
                            vec![Node::List {
                                ordered: false,
                                start: 1,
                                items: vec![plain_item(vec![wide_embed("nested-3.png")])],
                            }],
                        )],
                    }]));
                    for idx in 2..=10 {
                        outer.push(plain_item(vec![Node::Paragraph(vec![plain(&format!("Row {idx}"))])]));
                    }
                    outer
                },
            }]),
            expected_painted_embeds: 1,
        },
    ]
}

fn depth_and_markdown_cases() -> Vec<ContainerCase> {
    let mut md_task_nodes = markdown::to_nodes("- [ ] ![wide](asset:md-task.png)\n", &DocumentLimits);
    patch_wide_embed_dims(&mut md_task_nodes);

    let mut md_ord10 = String::new();
    for idx in 1..=10 {
        if idx == 1 {
            md_ord10.push_str("1. ![wide](asset:md-ord10.png)\n");
        } else {
            let _ = writeln!(md_ord10, "{idx}. Row {idx}");
        }
    }
    let mut md_ord10_nodes = markdown::to_nodes(&md_ord10, &DocumentLimits);
    patch_wide_embed_dims(&mut md_ord10_nodes);

    vec![
        ContainerCase {
            name: "nested_lists_at_depth_cutoff",
            body: BlockBody::Agent(vec![wrap_nested_lists(
                MAX_RENDER_DEPTH,
                wide_embed("depth-32-list.png"),
            )]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "nested_lists_beyond_depth_cutoff",
            body: BlockBody::Agent(vec![wrap_nested_lists(
                MAX_RENDER_DEPTH + 1,
                wide_embed("depth-33-list.png"),
            )]),
            expected_painted_embeds: 0,
        },
        ContainerCase {
            name: "nested_quotes_at_depth_cutoff",
            body: BlockBody::Agent(vec![wrap_nested_quotes(
                MAX_RENDER_DEPTH,
                wide_embed("depth-32-quote.png"),
            )]),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "nested_quotes_beyond_depth_cutoff",
            body: BlockBody::Agent(vec![wrap_nested_quotes(
                MAX_RENDER_DEPTH + 1,
                wide_embed("depth-33-quote.png"),
            )]),
            expected_painted_embeds: 0,
        },
        ContainerCase {
            name: "markdown_parsed_task_item",
            body: BlockBody::Agent(md_task_nodes),
            expected_painted_embeds: 1,
        },
        ContainerCase {
            name: "markdown_parsed_ordered_10_items",
            body: BlockBody::Agent(md_ord10_nodes),
            expected_painted_embeds: 1,
        },
    ]
}

struct RecordingPlaceholderEmbedPainter {
    inner: PlaceholderEmbedPainter,
    painted_height_sum: f32,
    painted_measure_sum: f32,
    painted_count: usize,
}

impl RecordingPlaceholderEmbedPainter {
    const fn new() -> Self {
        Self {
            inner: PlaceholderEmbedPainter,
            painted_height_sum: 0.0,
            painted_measure_sum: 0.0,
            painted_count: 0,
        }
    }

    fn reset(&mut self) {
        self.painted_height_sum = 0.0;
        self.painted_measure_sum = 0.0;
        self.painted_count = 0;
    }
}

impl EmbedPainter for RecordingPlaceholderEmbedPainter {
    fn measure_embed_height(
        &self,
        ui: &mut Ui,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<f32> {
        self.inner.measure_embed_height(ui, embed, max_width, metrics)
    }

    fn paint_embed(
        &mut self,
        ui: &mut Ui,
        block_id: BlockId,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<ConversationAction> {
        if let Some(height) = self.inner.measure_embed_height(ui, embed, max_width, metrics) {
            self.painted_measure_sum += height;
        }
        self.painted_count += 1;
        let resp = ui.scope(|ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            self.inner.paint_embed(ui, block_id, embed, max_width, metrics)
        });
        self.painted_height_sum += resp.response.rect.height();
        resp.inner
    }
}

#[test]
fn embed_probe_converges_for_every_container_kind_and_zoom() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let size = Vec2::new(760.0, 520.0);
    let cases = audit_container_cases();
    let mut failures: Vec<String> = Vec::new();

    for (case_idx, case) in cases.iter().enumerate() {
        for (zoom_idx, zoom) in [1.0_f32, 1.5_f32, 3.0_f32].into_iter().enumerate() {
            let salt = 9000 + u64::try_from(case_idx * 10 + zoom_idx).expect("fits u64");
            verify_container_zoom_cell(case, zoom, salt, size, &mut failures);
        }
    }

    assert!(
        failures.is_empty(),
        "embed-width probe failed to converge on {} checks:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn verify_container_zoom_cell(case: &ContainerCase, zoom: f32, salt: u64, size: Vec2, failures: &mut Vec<String>) {
    let label = format!("case={} zoom={zoom}", case.name);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let mut view = ConversationView::new(salt);
    let options = ConversationViewOptions {
        zoom,
        ..ConversationViewOptions::default()
    };
    let doc = make_doc(
        vec![Block {
            id: BlockId::new(1),
            body: case.body.clone(),
        }],
        1,
    );
    view.set_scroll_offset_y(0.0);

    let mut recorder = RecordingPlaceholderEmbedPainter::new();
    let _ = capture_frame(&ctx, &mut clock, size, &mut view, &doc, options, &mut recorder);
    if view.last_frame_offscreen_premeasures() < 1 {
        failures.push(format!("{label}: cold frame 1 did 0 offscreen pre-measures"));
    }
    if recorder.painted_count != case.expected_painted_embeds {
        failures.push(format!(
            "{label}: frame 1 painted_count={} expected={}",
            recorder.painted_count, case.expected_painted_embeds
        ));
    }

    recorder.reset();
    let _ = capture_frame(&ctx, &mut clock, size, &mut view, &doc, options, &mut recorder);
    let frame2_premeasures = view.last_frame_offscreen_premeasures();
    if frame2_premeasures != 0 {
        failures.push(format!(
            "{label}: frame 2 offscreen pre-measures={frame2_premeasures} (expected 0)"
        ));
    }
    if recorder.painted_count != case.expected_painted_embeds {
        failures.push(format!(
            "{label}: frame 2 painted_count={} expected={}",
            recorder.painted_count, case.expected_painted_embeds
        ));
    }

    let metrics = ConversationMetrics::for_zoom(zoom, ResolvedTheme::Dark);
    let column_width = view.last_layout().column_rect.map_or(
        (size.x - metrics.scroll_pad_x * 2.0)
            .max(80.0)
            .min(metrics.max_column_width),
        |r| r.width(),
    );
    let probe_sum = probe_block_sum(&ctx, &mut clock, size, &doc.blocks[0].body, column_width, &metrics);
    let slot_embed_sum = view.virtual_list.slots()[0].embed_height_sum;
    check_embed_sums(
        &label,
        case.expected_painted_embeds,
        probe_sum,
        slot_embed_sum,
        &recorder,
        failures,
    );

    if frame2_premeasures == 0 {
        assert_idle_zero_repaints(&ctx, &mut clock, size, &mut view, &doc, options, &label);
    }
}

fn probe_block_sum(
    ctx: &egui::Context,
    clock: &mut SteppedClock,
    size: Vec2,
    body: &BlockBody,
    column_width: f32,
    metrics: &ConversationMetrics,
) -> f32 {
    let mut probe_sum = None;
    let _ = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(clock.next_time()),
                ..RawInput::default()
            },
            |ui| {
                probe_sum = measure_block_embed_heights(ui, body, column_width, metrics, &PlaceholderEmbedPainter);
            },
        )
        .discard_textures();
    probe_sum.expect("placeholder probe must return Some")
}

fn check_embed_sums(
    label: &str,
    expected_painted_embeds: usize,
    probe_sum: f32,
    slot_embed_sum: f32,
    recorder: &RecordingPlaceholderEmbedPainter,
    failures: &mut Vec<String>,
) {
    let measure_diff = (probe_sum - recorder.painted_measure_sum).abs();
    if measure_diff > OFFSET_EPSILON {
        failures.push(format!(
            "{label}: probe_sum={probe_sum:.4} != painted_measure_sum={:.4} (diff={measure_diff:.4} > {OFFSET_EPSILON})",
            recorder.painted_measure_sum
        ));
    }
    // egui quantizes each `allocate_exact_size` to GUI_ROUNDING (1/32 pt).
    #[allow(clippy::cast_precision_loss)]
    let gui_rounding_bound = (expected_painted_embeds as f32) * (1.0 / 32.0) + OFFSET_EPSILON;
    let painted_rect_diff = (probe_sum - recorder.painted_height_sum).abs();
    if painted_rect_diff > gui_rounding_bound {
        failures.push(format!(
            "{label}: probe_sum={probe_sum:.4} != painted_height_sum={:.4} (diff={painted_rect_diff:.4} > {gui_rounding_bound:.4})",
            recorder.painted_height_sum
        ));
    }
    let slot_diff = (probe_sum - slot_embed_sum).abs();
    if slot_diff > OFFSET_EPSILON {
        failures.push(format!(
            "{label}: probe_sum={probe_sum:.4} != slot_embed_sum={slot_embed_sum:.4} (diff={slot_diff:.4} > {OFFSET_EPSILON})"
        ));
    }
    if expected_painted_embeds == 0 {
        if probe_sum != 0.0 || recorder.painted_height_sum != 0.0 {
            failures.push(format!(
                "{label}: expected 0.0 beyond MAX_RENDER_DEPTH, got probe_sum={probe_sum:.4} painted_height_sum={:.4}",
                recorder.painted_height_sum
            ));
        }
    } else if probe_sum <= 0.0 || recorder.painted_height_sum <= 0.0 {
        failures.push(format!(
            "{label}: expected positive embed height, got probe_sum={probe_sum:.4} painted_height_sum={:.4}",
            recorder.painted_height_sum
        ));
    }
}

struct CutoffProbeEmbedPainter {
    inner: PlaceholderEmbedPainter,
    forbidden_asset: &'static str,
}

impl EmbedPainter for CutoffProbeEmbedPainter {
    fn measure_embed_height(
        &self,
        ui: &mut Ui,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<f32> {
        if embed.asset.as_str() == self.forbidden_asset {
            return None;
        }
        self.inner.measure_embed_height(ui, embed, max_width, metrics)
    }

    fn paint_embed(
        &mut self,
        ui: &mut Ui,
        block_id: BlockId,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<ConversationAction> {
        assert_ne!(
            embed.asset.as_str(),
            self.forbidden_asset,
            "paint path must not descend past MAX_RENDER_DEPTH"
        );
        self.inner.paint_embed(ui, block_id, embed, max_width, metrics)
    }
}

#[test]
fn depth_cutoff_matches_between_paint_and_probe_for_embeds_beyond_max_render_depth() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(760.0, 520.0);
    let options = ConversationViewOptions::default();

    let body = BlockBody::Agent(vec![
        wide_embed("visible-top.png"),
        wrap_nested_lists(MAX_RENDER_DEPTH + 1, wide_embed("beyond-cutoff.png")),
        wrap_nested_quotes(MAX_RENDER_DEPTH + 1, wide_embed("beyond-cutoff.png")),
    ]);
    let doc = make_doc(
        vec![Block {
            id: BlockId::new(1),
            body,
        }],
        1,
    );

    let mut view = ConversationView::new(9801);
    view.set_scroll_offset_y(0.0);
    let mut painter = CutoffProbeEmbedPainter {
        inner: PlaceholderEmbedPainter,
        forbidden_asset: "beyond-cutoff.png",
    };

    let _ = capture_frame(&ctx, &mut clock, size, &mut view, &doc, options, &mut painter);
    assert!(view.last_frame_offscreen_premeasures() >= 1);

    let _ = capture_frame(&ctx, &mut clock, size, &mut view, &doc, options, &mut painter);
    assert_eq!(
        view.last_frame_offscreen_premeasures(),
        0,
        "embeds beyond MAX_RENDER_DEPTH must never trigger frame 2 offscreen re-measures or None probe fallback"
    );
    assert_idle_zero_repaints(&ctx, &mut clock, size, &mut view, &doc, options, "beyond depth cutoff");
}
