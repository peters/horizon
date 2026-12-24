//! An update must shape only the text that changed.

use std::fmt::Write as _;

use egui::{Context, Pos2, RawInput, Rect, Vec2, vec2};
use horizon_conversation::{Block, BlockBody, BlockId, CodeToken, ConversationDocument, Node, TokenClass, ToolCall};

use super::code::build_code_job;
use super::line_parts::{LINES_PER_PART, layout_in_parts};
use super::tests::{metrics_for_test, plain, run_frame, test_ctx};
use super::{ConversationView, ConversationViewOptions};
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

const SIZE: Vec2 = vec2(900.0, 700.0);

fn doc(nodes: Vec<Node>, revision: u64) -> ConversationDocument {
    let block = Block {
        id: BlockId(1),
        body: BlockBody::Agent(nodes),
    };
    ConversationDocument::from_parts(true, vec![block], None, revision, Vec::new())
}

fn code_lines(count: usize) -> String {
    let mut text = String::new();
    for line in 0..count {
        let _ = writeln!(
            text,
            "    let sample_{line:04} = tide_pool.read_level({line:04}, \"outer\");"
        );
    }
    text
}

fn code_doc(lines: usize, revision: u64) -> ConversationDocument {
    let code = Node::Code {
        language: Some("rust".to_owned()),
        text: code_lines(lines),
        tokens: Vec::new(),
    };
    doc(vec![code], revision)
}

#[expect(
    clippy::redundant_closure_for_method_calls,
    reason = "the method path does not compile: `FontsView` has a lifetime"
)]
fn layouts_in_cache(ctx: &Context) -> usize {
    ctx.fonts(|fonts| fonts.num_galleys_in_cache())
}

/// Text layouts that epaint had to shape in this frame. One line of a galley
/// with line breaks is one layout, and the whole galley is one more.
fn shaped_layouts(ctx: &Context, view: &mut ConversationView, doc: &ConversationDocument) -> usize {
    let mut shaped = 0;
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
        ..RawInput::default()
    };
    let _ = ctx
        .run_ui(input, |ui| {
            let before = layouts_in_cache(ui.ctx());
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = view.show(ui, doc, ConversationViewOptions::default());
            });
            shaped += layouts_in_cache(ui.ctx()) - before;
        })
        .discard_textures();
    shaped
}

#[test]
fn a_new_line_in_a_long_code_block_does_not_shape_the_earlier_lines() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(9101);
    for _ in 0..4 {
        let _ = shaped_layouts(&ctx, &mut view, &code_doc(600, 1));
    }
    assert_eq!(
        shaped_layouts(&ctx, &mut view, &code_doc(600, 1)),
        0,
        "a steady frame shapes nothing"
    );

    // The lines of one part, the part itself, and the label in the header.
    let limit = LINES_PER_PART + 4;
    for step in 1..=20_usize {
        let doc = code_doc(600 + step, 1 + step as u64);
        let shaped = shaped_layouts(&ctx, &mut view, &doc);
        assert!(
            (1..=limit).contains(&shaped),
            "line {} shaped {shaped} text layouts, the limit is {limit}",
            600 + step
        );
        // The caret, the pointer or another panel paints between two updates.
        assert_eq!(shaped_layouts(&ctx, &mut view, &doc), 0, "the frame after the update");
    }
}

/// Every third line is a string. The first token is a comment over more lines
/// than one part, as in a long block comment.
fn tokens_for(text: &str) -> Vec<CodeToken> {
    let at = |offset: usize| u32::try_from(offset).expect("a short text");
    let mut tokens = Vec::new();
    let mut start = 0;
    for (index, line) in text.split_inclusive('\n').enumerate() {
        let end = start + line.len();
        if index == LINES_PER_PART + 2 {
            tokens.push(CodeToken {
                range: at(1)..at(end),
                class: TokenClass::Comment,
            });
        } else if index > LINES_PER_PART + 2 && index % 3 == 0 && line.len() > 6 {
            tokens.push(CodeToken {
                range: at(start + 2)..at(end - 1),
                class: TokenClass::String,
            });
        }
        start = end;
    }
    tokens
}

#[test]
fn a_galley_joined_from_parts_is_the_galley_of_the_whole_text() {
    let edge = LINES_PER_PART;
    let mut texts: Vec<String> = [0, 1, edge - 1, edge, edge + 1, 2 * edge, 5 * edge + 3]
        .into_iter()
        .map(code_lines)
        .collect();
    texts.extend(texts.clone().iter().map(|text| text.trim_end_matches('\n').to_owned()));
    // Blank lines on both sides of each edge, and a text of blank lines only.
    texts.push(format!("{}\n\n{}\n\n\n", code_lines(edge - 1), code_lines(edge)));
    texts.push("\n".repeat(edge));
    texts.push("\n".repeat(3 * edge + 1));
    texts.push(code_lines(3 * edge).replace("sample", "\u{e5}\u{4f60}\u{1f30a}\t"));

    for (theme, zoom, pixels_per_point) in [
        (ResolvedTheme::Dark, 1.0, 1.0),
        (ResolvedTheme::Light, 1.5, 1.0),
        (ResolvedTheme::Dark, 0.8, 1.5),
        (ResolvedTheme::Light, 1.1, 2.0),
    ] {
        let _theme = with_theme(theme);
        let ctx = test_ctx();
        ctx.set_pixels_per_point(pixels_per_point);
        let metrics = metrics_for_test(zoom, theme);
        for _ in 0..2 {
            let _ = ctx
                .run_ui(RawInput::default(), |ui| {
                    for text in &texts {
                        for tokens in [Vec::new(), tokens_for(text)] {
                            let job = build_code_job(text, &tokens, &metrics);
                            let whole = ui.painter().layout_job(job.clone());
                            let joined = layout_in_parts(ui, job, &[]);
                            assert_eq!(joined.galley.text(), text);
                            assert!(
                                *joined.galley == *whole,
                                "zoom {zoom}, {pixels_per_point} pixels per point, {} tokens, text {text:?}",
                                tokens.len()
                            );
                        }
                    }
                })
                .discard_textures();
        }
    }
}

#[test]
fn a_change_shapes_only_its_own_part_and_a_new_scale_shapes_all() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let metrics = metrics_for_test(1.0, ResolvedTheme::Dark);
    let text = code_lines(4 * LINES_PER_PART);
    let changed = text.replacen("sample_0000", "sample_wxyz", 1);
    let mut parts = None;
    let _ = ctx
        .run_ui(RawInput::default(), |ui| {
            let job = |text: &str| build_code_job(text, &[], &metrics);
            let first = layout_in_parts(ui, job(&text), &[]);
            assert_eq!((first.parts.len(), first.shaped), (4, 4));
            assert_eq!(layout_in_parts(ui, job(&text), &first.parts).shaped, 0);
            let edited = layout_in_parts(ui, job(&changed), &first.parts);
            assert_eq!(edited.shaped, 1);
            assert_eq!(edited.galley.text(), changed);
            parts = Some(first.parts);
        })
        .discard_textures();
    ctx.set_pixels_per_point(2.0);
    let _ = ctx.run_ui(RawInput::default(), |_| {}).discard_textures();
    let _ = ctx
        .run_ui(RawInput::default(), |ui| {
            assert!((ui.ctx().pixels_per_point() - 2.0).abs() < f32::EPSILON);
            let earlier = parts.as_deref().expect("the first pass ran");
            let scaled = layout_in_parts(ui, build_code_job(&text, &[], &metrics), earlier);
            assert_eq!(scaled.shaped, 4, "rows of another scale are not reused");
        })
        .discard_textures();
}

/// A table with two columns that wrap and four that do not.
fn table(rows: usize) -> Node {
    let cell = |row: usize, col: usize| {
        vec![plain(&if col < 2 {
            format!(
                "Station {row:02} column {col} records each high and low water mark of the outer harbour for the year"
            )
        } else {
            format!("r{row:02}c{col}")
        })]
    };
    Node::Table {
        head: (0..6).map(|col| vec![plain(&format!("Head {col}"))]).collect(),
        rows: (0..rows)
            .map(|row| (0..6).map(|col| cell(row, col)).collect())
            .collect(),
    }
}

#[test]
fn text_that_grows_below_a_table_does_not_shape_the_table_again() {
    let ctx = test_ctx();
    let mut view = ConversationView::new(9102);
    let options = ConversationViewOptions::default();
    let below = |tail: &str, revision| doc(vec![table(40), Node::Paragraph(vec![plain(tail)])], revision);
    for _ in 0..3 {
        let _ = run_frame(&ctx, SIZE, &mut view, &below("The levels agree", 1), options);
    }
    assert_eq!(view.last_frame_shaped_galleys(), 0, "a steady frame shapes nothing");
    let _ = run_frame(&ctx, SIZE, &mut view, &below("The levels agree well", 2), options);
    assert_eq!(view.last_frame_shaped_galleys(), 1, "only the paragraph changed");
}

#[test]
fn a_new_table_row_shapes_its_own_cells() {
    let ctx = test_ctx();
    let mut view = ConversationView::new(9103);
    let options = ConversationViewOptions::default();
    let _ = run_frame(&ctx, SIZE, &mut view, &doc(vec![table(40)], 1), options);
    for step in 1..=3 {
        let doc = doc(vec![table(40 + step)], 1 + step as u64);
        let _ = run_frame(&ctx, SIZE, &mut view, &doc, options);
        // Six cells, and the second pass for two wide cells of the row and of the head.
        let shaped = view.last_frame_shaped_galleys();
        assert!((6..=10).contains(&shaped), "row {} shaped {shaped} galleys", 40 + step);
    }
}

#[test]
fn a_table_in_new_colours_is_shaped_again() {
    let ctx = test_ctx();
    let mut view = ConversationView::new(9104);
    let options = ConversationViewOptions::default();
    let doc = doc(vec![table(4)], 1);
    let first = {
        let _theme = with_theme(ResolvedTheme::Dark);
        let _ = run_frame(&ctx, SIZE, &mut view, &doc, options);
        view.last_frame_shaped_galleys()
    };
    let _theme = with_theme(ResolvedTheme::Light);
    let _ = run_frame(&ctx, SIZE, &mut view, &doc, options);
    assert_eq!(view.last_frame_shaped_galleys(), first);
}

fn tool_doc(calls: usize, name: &str, revision: u64) -> ConversationDocument {
    let calls = (0..calls)
        .map(|call| ToolCall {
            name: name.to_owned(),
            argument: format!("scripts/check-tide.sh --station {call:02}"),
            preview: (0..20)
                .map(|line| format!("station {call:02} sample {line:02}: level ok"))
                .collect(),
        })
        .collect();
    let block = Block {
        id: BlockId(1),
        body: BlockBody::ToolRun(calls),
    };
    ConversationDocument::from_parts(true, vec![block], None, revision, Vec::new())
}

#[test]
fn one_more_call_in_an_open_tool_group_shapes_only_the_new_rows() {
    let ctx = test_ctx();
    let mut view = ConversationView::new(9105);
    let options = ConversationViewOptions {
        expand_tool_runs_by_default: true,
        ..ConversationViewOptions::default()
    };
    for _ in 0..3 {
        let _ = run_frame(&ctx, SIZE, &mut view, &tool_doc(20, "Bash", 1), options);
    }
    assert_eq!(view.last_frame_shaped_galleys(), 0, "a steady frame shapes nothing");
    let _ = run_frame(&ctx, SIZE, &mut view, &tool_doc(21, "Bash", 2), options);
    // The name, the argument and 20 rows of output, and the two labels of the group.
    assert_eq!(view.last_frame_shaped_galleys(), 24, "one more call");
    // A wider name leaves less room for the argument beside it. The output keeps its rows.
    let _ = run_frame(&ctx, SIZE, &mut view, &tool_doc(21, "Terminal", 3), options);
    assert_eq!(view.last_frame_shaped_galleys(), 21 * 2 + 1, "other names");
}
