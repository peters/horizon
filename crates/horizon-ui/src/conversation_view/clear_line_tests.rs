//! The line of a `/clear` and the dimmed messages above it.

use std::collections::HashMap;

use egui::epaint::{ClippedShape, TextShape};
use egui::{Color32, Context, Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2, pos2};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, Node};
use horizon_core::{FindQuery, count_matches};

use super::divider::CLEAR_DETAIL;
use super::find::{FindGalleyCache, FindPaint, FindScope};
use super::find_tool_badge::ToolBadgeCache;
use super::style::{ConversationMetrics, cleared_opacity};
use super::tests::{linked, plain, test_ctx};
use super::{ConversationAction, ConversationView, ConversationViewOptions, PlaceholderEmbedPainter};
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::{self, ResolvedTheme};

const CLEARED: &str = "Conversation cleared";
const COMPACTED: &str = "Conversation compacted";
const URL: &str = "https://example.org/harbor/tide-table";
const SCREEN: Vec2 = Vec2::new(900.0, 900.0);
const THEMES: [ResolvedTheme; 2] = [ResolvedTheme::Dark, ResolvedTheme::Light];

fn person(line: u64, text: &str) -> Block {
    block(line, BlockBody::Person(vec![Node::Paragraph(vec![plain(text)])]))
}

fn agent(line: u64, inlines: Vec<Inline>) -> Block {
    block(line, BlockBody::Agent(vec![Node::Paragraph(inlines)]))
}

fn divider(line: u64, label: &str) -> Block {
    block(line, BlockBody::Divider(label.to_owned()))
}

fn block(line: u64, body: BlockBody) -> Block {
    Block {
        id: BlockId::new(line),
        body,
    }
}

struct Scene {
    ctx: Context,
    view: ConversationView,
    doc: ConversationDocument,
    options: ConversationViewOptions,
    size: Vec2,
    actions: Vec<ConversationAction>,
}

impl Scene {
    fn new(blocks: Vec<Block>) -> Self {
        Self::sized(blocks, SCREEN)
    }

    fn sized(blocks: Vec<Block>, size: Vec2) -> Self {
        Self {
            ctx: test_ctx(),
            view: ConversationView::new(334),
            doc: ConversationDocument::from_parts(true, blocks, None, 1, Vec::new()),
            options: ConversationViewOptions::default(),
            size,
            actions: Vec::new(),
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            events,
            ..RawInput::default()
        };
        self.ctx
            .run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let output = self.view.show(ui, &self.doc, self.options);
                    self.actions.extend(output.actions);
                });
            })
            .discard_textures()
    }

    fn settled(&mut self) -> Vec<ClippedShape> {
        for _ in 0..2 {
            self.frame(Vec::new());
        }
        self.frame(Vec::new()).shapes
    }

    fn height_of(&self, line: u64) -> (f32, f32) {
        let slot = self.view.virtual_list.find_slot(BlockId::new(line)).expect("slot");
        assert!(slot.measured);
        (slot.estimate, slot.height)
    }
}

fn texts(shapes: &[ClippedShape]) -> Vec<&TextShape> {
    fn visit<'a>(shape: &'a Shape, out: &mut Vec<&'a TextShape>) {
        match shape {
            Shape::Text(text) => out.push(text),
            Shape::Vec(children) => children.iter().for_each(|child| visit(child, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in shapes {
        visit(&clipped.shape, &mut out);
    }
    out
}

fn text<'a>(shapes: &'a [ClippedShape], words: &str) -> &'a TextShape {
    texts(shapes)
        .into_iter()
        .find(|text| text.galley.text().contains(words))
        .unwrap_or_else(|| panic!("{words:?} is not on the screen"))
}

fn opacity(shapes: &[ClippedShape], words: &str) -> f32 {
    text(shapes, words).opacity_factor
}

fn screen_rect(text: &TextShape) -> Rect {
    text.galley.rect.translate(text.pos.to_vec2())
}

/// Each horizontal rule on the row of `label`, as its ends, width and color.
fn rules_beside(shapes: &[ClippedShape], label: Rect) -> Vec<(f32, f32, f32, Color32)> {
    shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            Shape::LineSegment { points: [a, b], stroke }
                if (a.y - b.y).abs() < 0.01 && label.y_range().contains(a.y) =>
            {
                Some((a.x, b.x, stroke.width, stroke.color))
            }
            _ => None,
        })
        .collect()
}

fn session(line: u64, name: &str) -> [Block; 2] {
    [
        person(line, &format!("{name} request")),
        agent(line + 1, vec![plain(&format!("{name} answer"))]),
    ]
}

#[test]
fn a_clear_line_is_an_accent_line_with_what_it_means_below() {
    for resolved in THEMES {
        let _guard = with_theme(resolved);
        let mut scene = Scene::new(
            [
                session(1, "Harbor").to_vec(),
                vec![divider(10, CLEARED)],
                session(20, "Orchard").to_vec(),
            ]
            .concat(),
        );
        let shapes = scene.settled();
        let column = scene.view.last_layout().column_rect.expect("column");

        let label = text(&shapes, CLEARED);
        assert!(
            label
                .galley
                .job
                .sections
                .iter()
                .all(|s| s.format.color == theme::ACCENT())
        );
        let label = screen_rect(label);
        let rules = rules_beside(&shapes, label);
        assert_eq!(rules.len(), 2, "one rule on each side");
        for (_, _, width, color) in &rules {
            assert_eq!(*color, theme::ACCENT());
            assert!(*width >= 1.5);
        }
        assert!((rules[0].0 - column.left()).abs() < 1.0 && (rules[1].1 - column.right()).abs() < 1.0);

        let detail = screen_rect(text(&shapes, CLEAR_DETAIL));
        assert!((label.center().x - column.center().x).abs() < 1.0);
        assert!(
            (detail.center().x - column.center().x).abs() < 1.0,
            "{detail:?} in {column:?}"
        );
        assert!(detail.top() >= label.bottom() - 1.0 && detail.top() < label.bottom() + 16.0);
        assert!(detail.bottom() <= screen_rect(text(&shapes, "Orchard request")).top());
    }
}

#[test]
fn a_compact_line_is_thin_and_dims_nothing() {
    let mut scene = Scene::new(
        [
            session(1, "Harbor").to_vec(),
            vec![divider(10, COMPACTED)],
            session(20, "Orchard").to_vec(),
        ]
        .concat(),
    );
    let shapes = scene.settled();
    let label = text(&shapes, COMPACTED);
    assert!(
        label
            .galley
            .job
            .sections
            .iter()
            .all(|s| s.format.color == theme::FG_SOFT())
    );
    for (_, _, width, color) in rules_beside(&shapes, screen_rect(label)) {
        assert_ne!(color, theme::ACCENT());
        assert!(width < 1.5, "{width}");
    }
    assert!(texts(&shapes).iter().all(|text| text.galley.text() != CLEAR_DETAIL));
    for text in texts(&shapes) {
        assert_eq!(text.opacity_factor, 1.0, "{:?}", text.galley.text());
    }
}

#[test]
fn the_blocks_above_the_newest_clear_line_are_dimmed() {
    for resolved in THEMES {
        let _guard = with_theme(resolved);
        let dim = cleared_opacity(resolved);
        let mut scene = Scene::new(
            [
                session(1, "Harbor").to_vec(),
                vec![divider(5, COMPACTED)],
                session(6, "Lantern").to_vec(),
                vec![divider(10, CLEARED)],
                session(20, "Orchard").to_vec(),
            ]
            .concat(),
        );
        let shapes = scene.settled();
        for words in [
            "Harbor request",
            "Harbor answer",
            COMPACTED,
            "Lantern request",
            "Lantern answer",
        ] {
            assert_eq!(opacity(&shapes, words), dim, "{words}");
        }
        for words in [CLEARED, CLEAR_DETAIL, "Orchard request", "Orchard answer"] {
            assert_eq!(opacity(&shapes, words), 1.0, "{words}");
        }

        // A second clear moves the edge. The older line belongs to the dimmed part.
        scene.doc.blocks.push(divider(30, CLEARED));
        scene.doc.blocks.extend(session(40, "Meadow"));
        scene.doc.revision += 1;
        let shapes = scene.settled();
        assert_eq!(opacity(&shapes, "Orchard answer"), dim);
        assert_eq!(opacity(&shapes, "Meadow request"), 1.0);
        let lines: Vec<_> = texts(&shapes)
            .into_iter()
            .filter(|text| text.galley.text() == CLEARED)
            .map(|text| text.opacity_factor)
            .collect();
        assert_eq!(lines, [dim, 1.0]);
        let older = screen_rect(text(&shapes, CLEARED));
        for (_, _, _, color) in rules_beside(&shapes, older) {
            assert_eq!(color, theme::ACCENT().gamma_multiply(dim));
        }
    }
}

#[test]
fn an_agent_that_writes_the_words_dims_nothing() {
    let mut scene = Scene::new([session(1, "Harbor").to_vec(), vec![agent(10, vec![plain(CLEARED)])]].concat());
    let shapes = scene.settled();
    assert_eq!(opacity(&shapes, "Harbor answer"), 1.0);
    assert!(texts(&shapes).iter().all(|text| text.galley.text() != CLEAR_DETAIL));
}

#[test]
fn a_loaded_older_page_is_dimmed_at_the_same_revision() {
    let tail = [vec![divider(100, CLEARED)], session(110, "Orchard").to_vec()].concat();
    let mut scene = Scene::new(tail.clone());
    let shapes = scene.settled();
    assert_eq!(opacity(&shapes, "Orchard request"), 1.0);

    scene.doc.blocks = [session(1, "Harbor").to_vec(), tail].concat();
    scene.options.history.history_generation += 1;
    let shapes = scene.settled();
    assert_eq!(
        opacity(&shapes, "Harbor request"),
        cleared_opacity(theme::current_theme())
    );
    assert_eq!(opacity(&shapes, "Orchard request"), 1.0);

    // The page with the line leaves the window and only messages above no line stay.
    scene.doc.blocks = session(110, "Orchard").to_vec();
    scene.options.history.history_generation += 1;
    assert_eq!(opacity(&scene.settled(), "Orchard request"), 1.0);
}

/// The document changes without a new revision here. A frame that looks for the line again
/// would find none and draw the message at full strength.
#[test]
fn an_idle_frame_does_not_look_for_the_line_again() {
    let mut scene = Scene::new(
        [
            session(1, "Harbor").to_vec(),
            vec![divider(10, CLEARED)],
            session(20, "Orchard").to_vec(),
        ]
        .concat(),
    );
    let dim = cleared_opacity(theme::current_theme());
    assert_eq!(opacity(&scene.settled(), "Harbor answer"), dim);
    scene.doc.blocks[2] = divider(10, COMPACTED);
    assert_eq!(opacity(&scene.frame(Vec::new()).shapes, "Harbor answer"), dim);
    assert_eq!(scene.view.last_frame_shaped_galleys(), 0);
}

#[test]
fn dimmed_body_text_keeps_its_contrast_in_both_themes() {
    for resolved in THEMES {
        let _guard = with_theme(resolved);
        let dim = cleared_opacity(resolved);
        let over = |back: Color32, front: Color32| theme::composite_over(back, front.gamma_multiply(dim));
        let panel = theme::PANEL_BG();
        let bubble = over(panel, ConversationMetrics::person_bubble_fill());
        for (name, back) in [("panel", panel), ("bubble", bubble)] {
            let dimmed = theme::contrast_ratio(over(back, theme::FG()), back);
            assert!(dimmed >= 4.5, "{resolved:?} {name}: {dimmed}");
            assert!(
                dimmed < theme::contrast_ratio(theme::FG(), back) * 0.7,
                "{resolved:?} {name}: {dimmed} is not dim"
            );
        }
        assert!(theme::contrast_ratio(theme::ACCENT(), panel) >= 4.5);
    }
}

#[test]
fn the_height_estimate_of_both_lines_is_their_painted_height() {
    for width in [900.0, 460.0] {
        let blocks = [
            session(1, "Harbor").to_vec(),
            vec![divider(10, CLEARED), divider(12, COMPACTED)],
            session(20, "Orchard").to_vec(),
        ]
        .concat();
        let mut scene = Scene::sized(blocks, Vec2::new(width, 900.0));
        scene.settled();
        let (clear, compact) = (scene.height_of(10), scene.height_of(12));
        assert!((clear.0 - clear.1).abs() < 0.5, "{width}: {clear:?}");
        assert!((compact.0 - compact.1).abs() < 0.5, "{width}: {compact:?}");
        assert!(clear.1 > compact.1);
    }
}

#[test]
fn a_narrow_panel_wraps_the_second_row_in_the_column() {
    let mut scene = Scene::sized(
        [vec![divider(10, CLEARED)], session(20, "Orchard").to_vec()].concat(),
        Vec2::new(220.0, 900.0),
    );
    let shapes = scene.settled();
    let column = scene.view.last_layout().column_rect.expect("column");
    let detail = text(&shapes, CLEAR_DETAIL);
    assert!(detail.galley.rows.len() > 1 && !detail.galley.elided);
    let rect = screen_rect(detail);
    assert!(
        rect.left() >= column.left() - 1.0 && rect.right() <= column.right() + 1.0,
        "{rect:?} in {column:?}"
    );
    assert!(rect.bottom() <= screen_rect(text(&shapes, "Orchard request")).top());
}

#[test]
fn text_above_the_line_can_be_copied_and_its_link_opens() {
    let mut scene = Scene::new(
        [
            vec![agent(1, vec![plain("Harbor tide table is at "), linked(URL, URL)])],
            vec![divider(10, CLEARED)],
            session(20, "Orchard").to_vec(),
        ]
        .concat(),
    );
    let shapes = scene.settled();
    let row = screen_rect(text(&shapes, "Harbor tide table"));
    let button = |pos: Pos2, pressed: bool| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };

    let link = pos2(row.right() - 20.0, row.center().y);
    scene.frame(vec![Event::PointerMoved(link)]);
    scene.frame(vec![button(link, true)]);
    scene.frame(vec![button(link, false)]);
    assert_eq!(scene.actions, [ConversationAction::LinkClicked(URL.to_owned())]);

    let (start, end) = (
        pos2(row.left() + 0.5, row.center().y),
        pos2(row.right() - 0.5, row.center().y),
    );
    scene.frame(vec![Event::PointerMoved(start), button(start, true)]);
    scene.frame(vec![Event::PointerMoved(end)]);
    scene.frame(vec![button(end, false)]);
    let commands = scene.frame(vec![Event::Copy]).platform_output.commands;
    assert!(
        commands.iter().any(|command| matches!(
            command,
            egui::OutputCommand::CopyText(copied) if copied.starts_with("Harbor tide table is at")
        )),
        "{commands:?}"
    );
}

#[test]
fn find_and_turns_include_the_part_above_the_line() {
    let mut scene = Scene::sized(
        [
            session(1, "Harbor").to_vec(),
            vec![divider(10, CLEARED)],
            session(20, "Orchard").to_vec(),
        ]
        .concat(),
        Vec2::new(1800.0, 900.0),
    );
    let shapes = scene.settled();
    let column = scene.view.last_layout().column_rect.expect("column");
    let turns: Vec<_> = texts(&shapes)
        .into_iter()
        .filter(|text| text.pos.x < column.left())
        .map(|text| text.galley.text().to_owned())
        .collect();
    assert!(turns.iter().any(|turn| turn == "Harbor request"), "{turns:?}");
    assert!(turns.iter().any(|turn| turn == "Orchard request"), "{turns:?}");

    let query = FindQuery::new("Harbor", false).expect("query");
    let counted: Vec<_> = count_matches(&scene.doc, &query, true)
        .blocks
        .iter()
        .map(|hit| hit.block_id)
        .collect();
    assert_eq!(counted, [BlockId::new(1), BlockId::new(2)]);

    let mut galleys = FindGalleyCache::default();
    let mut painted = HashMap::new();
    let mut badges = ToolBadgeCache::default();
    let viewport = Rect::from_min_size(Pos2::ZERO, SCREEN);
    let output = scene.ctx.run_ui(RawInput::default(), |ui| {
        ui.scope_builder(egui::UiBuilder::new().max_rect(viewport), |ui| {
            let mut find = FindPaint::new(
                &query,
                FindScope::All,
                1,
                None,
                true,
                &mut galleys,
                &mut painted,
                &mut badges,
                None,
                viewport,
                14.0,
            );
            let mut embeds = PlaceholderEmbedPainter;
            let _ =
                scene
                    .view
                    .show_with_embeds_and_find(ui, &scene.doc, scene.options, &mut embeds, Some(&mut find), None);
        });
    });
    let _ = output.discard_textures();
    assert_eq!(painted.get(&BlockId::new(1)).copied(), Some(1));
    assert_eq!(painted.get(&BlockId::new(2)).copied(), Some(1));
}
