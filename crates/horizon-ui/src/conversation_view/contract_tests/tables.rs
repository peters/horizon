//! Tables use the width of the column: no cut column, no early line break.

use super::*;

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
