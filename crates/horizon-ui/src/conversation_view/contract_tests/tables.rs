//! Tables use the width of the column: no cut column, no early line break.

use egui::Color32;

use super::*;
use crate::theme;

/// Right edge and row count of each visible cell text.
fn cells(result: &FrameResult) -> Vec<(String, f32, usize)> {
    fn collect(shape: &Shape, out: &mut Vec<(String, f32, usize)>) {
        match shape {
            Shape::Text(text) => out.push((
                text.galley.text().to_owned(),
                text.pos.x + text.galley.rect.max.x,
                text.galley.rows.len(),
            )),
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in &result.shapes {
        collect(&clipped.shape, &mut out);
    }
    out
}

fn storage_table() -> ConversationDocument {
    let row = |cells: [&str; 4]| cells.map(|cell| vec![plain(cell)]).to_vec();
    ConversationDocument {
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Table {
                head: row(["Option", "Write path", "Read path", "When to choose it"]),
                rows: vec![
                    row([
                        "Append-only log",
                        "One file per station and day, flushed every ten minutes",
                        "Reads the last two files and merges them in memory before the curve is drawn",
                        "Few stations and a simple backup story",
                    ]),
                    row([
                        "Embedded database",
                        "One transaction per batch with a busy timeout",
                        "One indexed query returns the window that the page needs",
                        "One machine and many short reads",
                    ]),
                ],
            }]),
        }],
        revision: 1,
        ..ConversationDocument::default()
    }
}

#[test]
fn table_that_can_wrap_shows_every_column_and_a_wide_table_keeps_one_line_per_cell() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let doc = storage_table();
    for (width, wraps) in [(800.0_f32, true), (1200.0, true), (2400.0, false), (5000.0, false)] {
        let ctx = test_ctx();
        let mut view = ConversationView::new(140);
        let size = Vec2::new(width, 700.0);
        let options = ConversationViewOptions::default();
        let _ = run_frame_with_events(&ctx, size, vec![], &mut view, &doc, options);
        let frame = run_frame_with_events(&ctx, size, vec![], &mut view, &doc, options);
        let column = view.last_layout().column_rect.expect("column");
        let texts = cells(&frame);
        for cell in [
            "Few stations and a simple backup story",
            "One machine and many short reads",
        ] {
            let (_, right, _) = texts
                .iter()
                .find(|(text, _, _)| text == cell)
                .unwrap_or_else(|| panic!("width {width}: the last column is not in view"));
            assert!(
                *right <= column.max.x + 0.5,
                "width {width}: {cell:?} ends at {right}, column ends at {}",
                column.max.x
            );
        }
        let long = texts
            .iter()
            .find(|(text, _, _)| text.starts_with("Reads the last"))
            .expect("cell");
        assert_eq!(long.2 > 1, wraps, "width {width}: {} rows", long.2);
    }
}

/// The strips of the fade over the full height of the `text`, and the color of the handle of the bar below it.
fn overflow_signs(result: &FrameResult, area: Rect, text: Rect) -> (usize, Option<Color32>) {
    fn look(shape: &Shape, area: Rect, text: Rect, out: &mut (usize, Option<Color32>)) {
        match shape {
            Shape::Rect(shape) => {
                let (rect, alpha) = (shape.rect, shape.fill.a());
                let over_text = rect.min.y <= text.min.y + 1.0 && rect.max.y >= text.max.y - 1.0;
                if (1..255).contains(&alpha) && rect.min.x >= area.max.x - 40.0 && over_text {
                    out.0 += 1;
                }
                let below_text = rect.min.y >= text.max.y && rect.max.y <= area.max.y;
                if alpha == 255 && below_text && rect.height() <= 12.0 && rect.width() < area.width() * 0.8 {
                    out.1 = Some(shape.fill);
                }
            }
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| look(shape, area, text, out)),
            _ => {}
        }
    }
    let mut out = (0, None);
    for clipped in &result.shapes {
        look(&clipped.shape, area, text, &mut out);
    }
    out
}

/// The largest difference of one color channel.
fn contrast(a: Color32, b: Color32) -> u8 {
    (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap_or_default()
}

#[test]
fn only_a_table_wider_than_the_panel_shows_that_there_is_more_like_a_code_block() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let cell = |i: usize| vec![plain(&format!("Station {i} reads a steady tide of one metre"))];
    let table = |columns: usize| Node::Table {
        head: (0..columns).map(|i| vec![plain(&format!("Column {i}"))]).collect(),
        rows: vec![(0..columns).map(cell).collect()],
    };
    let code = Node::Code {
        language: None,
        text: "x".repeat(200),
        tokens: Vec::new(),
    };
    let mut signs = Vec::new();
    for (top, bottom, last, node, in_view) in [
        ("xxx", "xxx", "xxx", code, false),
        ("Column 0", "Station 0", "Column 5", table(6), false),
        ("Column 0", "Station 0", "Column 1", table(2), true),
    ] {
        let doc = doc_with_blocks(vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![
                Node::Paragraph(vec![plain("Before")]),
                node,
                Node::Paragraph(vec![plain("After")]),
            ]),
        }]);
        let ctx = test_ctx();
        ctx.set_visuals(theme::visuals_of(ResolvedTheme::Dark));
        let mut view = ConversationView::new(141);
        let size = Vec2::new(476.0, 700.0);
        let options = ConversationViewOptions::default();
        let first = run_frame_with_events(&ctx, size, vec![], &mut view, &doc, options);
        let mut frame = run_frame_with_events(&ctx, size, vec![], &mut view, &doc, options);
        for _ in 0..30 {
            frame = run_frame_with_events(&ctx, size, vec![], &mut view, &doc, options);
        }
        let column = view.last_layout().column_rect.expect("column");
        let above = find_text_rect(&frame.shapes, "Before").expect("text above");
        let below = find_text_rect(&frame.shapes, "After").expect("text below");
        let early = |text| find_text_rect(&first.shapes, text).expect("first frame").min.y;
        assert!(
            ((early("After") - early("Before")) - (below.min.y - above.min.y)).abs() < 0.01,
            "{last:?}: the bar moved the text below after the first frame"
        );
        let area = Rect::from_min_max(
            Pos2::new(column.min.x, above.max.y),
            Pos2::new(column.max.x, below.min.y),
        );
        let seen = find_text_rect(&frame.shapes, last).is_some_and(|rect| rect.max.x <= area.max.x);
        assert_eq!(seen, in_view, "control: {last:?} is in view");
        let rows = [top, bottom].map(|text| find_text_rect(&frame.shapes, text).expect("row"));
        signs.push(overflow_signs(&frame, area, rows[0].union(rows[1])));
    }
    for (name, (strips, handle)) in ["code block", "wide table"].into_iter().zip(&signs) {
        assert!(*strips > 1, "the {name} has no fade over its text: {signs:?}");
        let handle = handle.unwrap_or_else(|| panic!("the {name} has no bar: {signs:?}"));
        let seen = contrast(handle, theme::PANEL_BG());
        assert!(
            seen >= 60,
            "the bar of the {name} is almost the color of the panel: {seen}"
        );
    }
    assert_eq!(signs[2], (0, None), "the table that fits shows a bar or a fade");
}
