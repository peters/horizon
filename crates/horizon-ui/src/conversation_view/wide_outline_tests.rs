use egui::{
    Context, Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, RawInput, Rect, Vec2, pos2,
    vec2,
};
use horizon_conversation::{
    Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node, OUTLINE_ROW_MAX_CHARS, StatusLine,
    sanitize_outline_row_text,
};

use super::style::{
    COLUMN_EM, OUTLINE_EM, OUTLINE_GAP_EM, OUTLINE_START_EM, ViewColumns, column_bounds, text_layout, wide_layout,
};
use super::{ConversationView, ConversationViewOptions, HistoryExtentInput, ScrollToBlock};
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

fn person_block(line: u64, text: &str) -> Block {
    Block {
        id: BlockId::new(line),
        body: BlockBody::Person(vec![Node::Paragraph(vec![Inline {
            text: text.to_owned(),
            style: InlineStyle::default(),
            link: None,
        }])]),
    }
}

fn agent_block(line: u64, text: &str) -> Block {
    Block {
        id: BlockId::new(line),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
            text: text.to_owned(),
            style: InlineStyle::default(),
            link: None,
        }])]),
    }
}

fn make_doc(turns: usize, revision: u64) -> ConversationDocument {
    let mut blocks = Vec::with_capacity(turns * 2);
    for i in 0..turns {
        let base_line = (i as u64) * 10 + 1;
        blocks.push(person_block(
            base_line,
            &format!("Turn {i}: verify the tide-pool parser checks across widths."),
        ));
        blocks.push(agent_block(
            base_line + 2,
            &format!(
                "Agent reply {i}: ran all 14 tide-pool parser checks at 200, 120, and 60 columns with zero dropped blocks and stable block identifiers across reflow."
            ),
        ));
    }
    ConversationDocument {
        blocks,
        status: Some(StatusLine {
            text: "Working on tide-pool checks".to_owned(),
        }),
        revision,
        ..ConversationDocument::default()
    }
}

fn run_view_frame(
    ctx: &Context,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    size: Vec2,
    options: ConversationViewOptions,
    input: RawInput,
) -> super::ConversationViewOutput {
    let mut out = super::ConversationViewOutput::default();
    let full = ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            ui.set_min_size(size);
            ui.set_max_size(size);
            out = view.show(ui, doc, options);
        });
    });
    let _ = full.discard_textures();
    out
}

fn raw_input(size: Vec2, time: f64, events: Vec<Event>) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        time: Some(time),
        events,
        ..RawInput::default()
    }
}

#[test]
fn wide_layout_gives_all_width_beside_the_outline_to_the_column() {
    for w in [0.0_f32, 520.0, 800.0, 1200.0, 1295.0, f32::NAN, f32::INFINITY] {
        let layout = text_layout(w, 1.0);
        assert!(
            wide_layout(w, &layout).is_none(),
            "width {w} has no space for the outline"
        );
    }

    // (view width, outline left, outline width, column left, column width)
    let expected = [
        (1680.0_f32, 27.0_f32, 261.0_f32, 342.0_f32, 1311.0_f32),
        (1816.0, 27.0, 261.0, 342.0, 1447.0),
        (2400.0, 28.5, 275.5, 361.0, 2010.5),
        (3400.0, 31.5, 304.5, 399.0, 2969.5),
        (5000.0, 33.0, 319.0, 418.0, 4549.0),
    ];
    for (w, o_left, o_w, c_left, c_w) in expected {
        let layout = text_layout(w, 1.0);
        let wide = wide_layout(w, &layout).unwrap_or_else(|| panic!("width {w} must be wide"));
        for (name, got, want) in [
            ("outline_left", wide.outline_left, o_left),
            ("outline_width", wide.outline_width, o_w),
            ("column_left", wide.column_left, c_left),
            ("column_width", wide.column_width, c_w),
        ] {
            assert!((got - want).abs() < 1e-2, "w={w}: {name}={got}, expected {want}");
        }
        assert!(
            (wide.column_left - (wide.outline_left + (OUTLINE_EM + OUTLINE_GAP_EM) * layout.body_size)).abs() < 1e-2
        );
    }

    // The start follows the text size: 72 em at 80 %, 150 % and 200 %.
    for (factor, start) in [(0.8_f32, 1044.0_f32), (1.5, 1944.0), (2.0, 2592.0)] {
        assert!(wide_layout(start - 1.0, &text_layout(start - 1.0, factor)).is_none());
        assert!(wide_layout(start, &text_layout(start, factor)).is_some());
    }
}

/// The view has no empty area: the margins are the side padding, and the rest
/// is the outline with its gap and the column.
#[test]
fn every_view_width_is_filled_and_no_width_moves_the_column_by_a_step() {
    for factor in [0.8, 1.0, 1.25, 1.5, 2.0] {
        let mut prev: Option<(f32, f32, f32)> = None;
        for w in 200_u16..=5120 {
            let width = f32::from(w);
            let layout = text_layout(width, factor);
            let em = layout.body_size;
            let (left, column) = column_bounds(width, &layout);
            let right = width - left - column;
            let label = format!("factor={factor} width={w}");
            assert!(right >= layout.side_pad - 1e-2, "{label}: right margin {right}");
            // Half of a space that is too small for the outline may stay at the right.
            assert!(
                right <= layout.side_pad + 3.0 * em + 1e-2,
                "{label}: right margin {right}"
            );
            if let Some(wide) = wide_layout(width, &layout) {
                assert!(wide.column_width >= COLUMN_EM * em, "{label}");
                if wide.outline_width > 0.0 {
                    assert!(
                        (right - layout.side_pad).abs() < 1e-2,
                        "{label}: the column ends at the padding"
                    );
                } else {
                    assert!(left <= layout.side_pad + 9.0 * em, "{label}: left margin {left}");
                }
            } else {
                assert!(width < OUTLINE_START_EM * em, "{label}");
                assert!((left - layout.side_pad).abs() < 1e-2, "{label}: left margin {left}");
            }
            if let Some((prev_em, prev_left, prev_column)) = prev
                && (prev_em - em).abs() < f32::EPSILON
            {
                assert!((left - prev_left).abs() <= 2.1, "{label}: left {prev_left} -> {left}");
                assert!(
                    column >= prev_column - 1e-2,
                    "{label}: column {prev_column} -> {column}"
                );
                assert!(column - prev_column <= 1.1, "{label}: column {prev_column} -> {column}");
            }
            prev = Some((em, left, column));
        }
    }
}

#[test]
fn rule_c_column_loading_status_and_jump_pill_share_column_x_in_wide_mode() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let mut view = ConversationView::new(42);
    let doc = make_doc(16, 1);
    let size = vec2(1816.0, 720.0);
    let options = ConversationViewOptions {
        history_paging_supported: true,
        history: HistoryExtentInput {
            unloaded_older_rows: 400,
            loaded_rows: 200,
            has_more_above: true,
            loading_older: true,
            history_generation: 1,
        },
        ..ConversationViewOptions::default()
    };

    let layout = text_layout(size.x, 1.0);
    let (expected_left, expected_width) = column_bounds(size.x, &layout);
    let expected_center = expected_left + expected_width * 0.5;

    // At the tail the viewport holds blocks, so the column rect exists.
    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.0, vec![]));
    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.05, vec![]));
    let col = view.last_layout().column_rect.expect("column rect at the tail");
    assert!(
        (col.min.x - expected_left).abs() <= 1.0,
        "col.min.x={} expected={}",
        col.min.x,
        expected_left
    );
    assert!((col.width() - expected_width).abs() <= 1.0);

    // At the top the reserve for older history holds the loading row.
    view.set_scroll_offset_y(0.0);
    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.1, vec![]));
    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.2, vec![]));
    let snap = view.last_layout();

    assert!((snap.scroll_rect.width() - size.x).abs() < 1.0);
    assert!((snap.scroll_rect.min.x).abs() < 1.0);

    let loading = snap.loading_row_rect.expect("loading row rect");
    assert!(loading.min.x >= expected_left - 1.0);
    assert!(loading.max.x <= expected_left + expected_width + 1.0);

    let status_inner = snap.status_inner_rect.expect("status inner rect");
    assert!((status_inner.min.x - expected_left).abs() <= 1.0);
    assert!((status_inner.width() - expected_width).abs() <= 1.0);

    let jump_rect = snap.jump_to_live_rect.expect("jump pill rect");
    assert!(
        (jump_rect.center().x - expected_center).abs() <= 1.5,
        "jump center {} != column center {}",
        jump_rect.center().x,
        expected_center
    );
}

#[test]
fn outline_opens_with_zero_prose_relayout_and_a_stable_anchor() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let mut view = ConversationView::new(77);
    let doc = make_doc(20, 1);
    let options = ConversationViewOptions::default();
    let start = vec2(1296.0, 700.0);

    let _ = run_view_frame(&ctx, &mut view, &doc, start, options, raw_input(start, 0.0, vec![]));
    let mid_block = doc.blocks[20].id;
    assert_eq!(
        view.scroll_to_block(mid_block, super::BlockAlign::Top),
        ScrollToBlock::Scheduled
    );
    let _ = run_view_frame(&ctx, &mut view, &doc, start, options, raw_input(start, 0.1, vec![]));
    let before = run_view_frame(&ctx, &mut view, &doc, start, options, raw_input(start, 0.2, vec![]));
    let scroll_before = view.scroll_offset_y();
    let col_before = view.last_layout().column_rect.expect("column at 1296 pt");
    assert!(view.outline_state().last_outline_rect().is_none());
    assert!((col_before.min.x - 27.0).abs() <= 1.0);

    let mut time = 0.3;
    let mut left = col_before.min.x;
    let mut outline_seen_at = None;
    for width in (1300_u16..=1610).step_by(10) {
        let size = vec2(f32::from(width), 700.0);
        let after = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, time, vec![]));
        time += 0.02;
        let col = view.last_layout().column_rect.expect("column rect");
        assert!((col.width() - col_before.width()).abs() <= 0.5, "width {width}");
        assert!(
            col.min.x >= left - 0.1 && col.min.x - left <= 21.0,
            "width {width}: column {left} -> {}",
            col.min.x
        );
        left = col.min.x;
        assert_eq!(
            view.last_frame_shaped_galleys(),
            0,
            "width {width}: no prose galley may be laid out again while the outline opens"
        );
        assert!(
            (after.total_height - before.total_height).abs() <= 0.5,
            "width {width}: no block height may change"
        );
        assert_eq!(after.first_visible_block, before.first_visible_block, "width {width}");
        assert!((view.scroll_offset_y() - scroll_before).abs() <= 0.5, "width {width}");
        if let Some(outline) = view.outline_state().last_outline_rect() {
            outline_seen_at.get_or_insert(width);
            assert!(
                outline.max.x < col.min.x,
                "width {width}: the outline must not touch the column"
            );
        }
    }
    assert_eq!(outline_seen_at, Some(1460), "the outline shows when its rows have room");
    assert!((left - 341.0).abs() <= 1.5, "column left {left} at the open outline");
}

#[test]
fn outline_sanitiser_escapes_hostile_chars_and_bounds_to_160_chars() {
    let hostile = "Check \u{202E}reversed\x07bell\u{200B}zwsp\n\tsecond   line";
    let nodes = vec![Node::Paragraph(vec![Inline {
        text: hostile.to_owned(),
        style: InlineStyle::default(),
        link: None,
    }])];
    let out = sanitize_outline_row_text(&nodes);
    assert!(out.contains("\\u{202E}"), "bidi override must be escaped: {out}");
    assert!(out.contains("\\x07"), "control char must be escaped: {out}");
    assert!(out.contains("\\u{200B}"), "zero-width char must be escaped: {out}");
    assert!(!out.contains('\n') && !out.contains('\t'));

    let long_nodes = vec![Node::Paragraph(vec![Inline {
        text: "word ".repeat(80),
        style: InlineStyle::default(),
        link: None,
    }])];
    let bounded = sanitize_outline_row_text(&long_nodes);
    assert!(bounded.chars().count() <= OUTLINE_ROW_MAX_CHARS);
    assert!(bounded.ends_with('…'));
}

#[test]
fn outline_build_cost_is_zero_on_same_revision_and_incremental_on_new_turn() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let mut view = ConversationView::new(99);
    let mut doc = make_doc(8, 1);
    let size = vec2(1680.0, 720.0);
    let options = ConversationViewOptions::default();

    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.0, vec![]));
    assert_eq!(view.outline_state().row_count(), 8);
    assert_eq!(view.outline_state().sync_scans(), 1);
    assert_eq!(view.outline_state().row_allocations(), 8);

    view.outline_state_mut().reset_test_counters();
    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.1, vec![]));
    assert_eq!(view.outline_state().sync_scans(), 0, "idle frame must not scan blocks");
    assert_eq!(
        view.outline_state().row_allocations(),
        0,
        "idle frame must not allocate rows"
    );
    assert_eq!(
        view.outline_state().galley_layouts(),
        0,
        "idle frame must not lay out outline galleys"
    );

    doc.blocks.push(person_block(200, "New turn 8 added on revision 2."));
    doc.revision = 2;
    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.2, vec![]));
    assert_eq!(view.outline_state().row_count(), 9);
    assert_eq!(view.outline_state().sync_scans(), 1);
    assert_eq!(
        view.outline_state().row_allocations(),
        1,
        "only the new turn may allocate"
    );
    assert_eq!(
        view.outline_state().galley_layouts(),
        1,
        "only the new turn galley may be laid out"
    );
}

#[test]
fn outline_wheel_isolation_from_transcript() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let mut view = ConversationView::new(123);
    let doc = make_doc(40, 1);
    let size = vec2(1680.0, 500.0);
    let options = ConversationViewOptions::default();

    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.0, vec![]));
    let turn5 = doc.blocks[10].id;
    assert_eq!(
        view.scroll_to_block(turn5, super::BlockAlign::Top),
        ScrollToBlock::Scheduled
    );
    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.1, vec![]));
    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.2, vec![]));

    let outline_rect = view.outline_state().last_outline_rect().expect("outline rect");
    let transcript_before = view.scroll_offset_y();
    let outline_before = view.outline_state().scroll_offset_y();

    let over_outline = outline_rect.center();
    let _ = run_view_frame(
        &ctx,
        &mut view,
        &doc,
        size,
        options,
        raw_input(
            size,
            0.3,
            vec![
                Event::PointerMoved(over_outline),
                Event::MouseWheel {
                    source: MouseWheelSource::Trackpad,
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0.0, -120.0),
                    phase: egui::TouchPhase::Move,
                    modifiers: Modifiers::NONE,
                },
            ],
        ),
    );
    assert!(view.outline_state().scroll_offset_y() > outline_before + 10.0);
    assert!((view.scroll_offset_y() - transcript_before).abs() <= 0.5);

    let outline_after_wheel = view.outline_state().scroll_offset_y();
    let over_left_band = pos2(outline_rect.min.x * 0.5, outline_rect.center().y);
    assert!(over_left_band.x < outline_rect.min.x);
    let _ = run_view_frame(
        &ctx,
        &mut view,
        &doc,
        size,
        options,
        raw_input(
            size,
            0.4,
            vec![
                Event::PointerMoved(over_left_band),
                Event::MouseWheel {
                    source: MouseWheelSource::Trackpad,
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0.0, -24.0),
                    phase: egui::TouchPhase::Move,
                    modifiers: Modifiers::NONE,
                },
            ],
        ),
    );
    assert!((view.outline_state().scroll_offset_y() - outline_after_wheel).abs() <= 0.5);
    assert!(view.scroll_offset_y() > transcript_before + 10.0);
}

#[test]
fn outline_drag_does_not_start_transcript_selection() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let mut view = ConversationView::new(124);
    let doc = make_doc(15, 1);
    let size = vec2(1680.0, 500.0);
    let options = ConversationViewOptions::default();

    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.0, vec![]));
    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.1, vec![]));

    let (_, _, first_row_rect) = view.outline_state().last_row_rects()[0];
    let start = first_row_rect.center();
    let end = pos2(size.x * 0.6, first_row_rect.center().y + 40.0);
    let _ = run_view_frame(
        &ctx,
        &mut view,
        &doc,
        size,
        options,
        raw_input(
            size,
            0.2,
            vec![
                Event::PointerMoved(start),
                Event::PointerButton {
                    pos: start,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        ),
    );
    let _ = run_view_frame(
        &ctx,
        &mut view,
        &doc,
        size,
        options,
        raw_input(size, 0.25, vec![Event::PointerMoved(end)]),
    );
    let _ = run_view_frame(
        &ctx,
        &mut view,
        &doc,
        size,
        options,
        raw_input(
            size,
            0.3,
            vec![Event::PointerButton {
                pos: end,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        ),
    );
    assert!(!super::selection::has_selected_text(&ctx));
}

#[test]
fn outline_click_and_keyboard_scroll_to_turn_and_current_row_follows_scroll() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let mut view = ConversationView::new(321);
    let doc = make_doc(15, 1);
    let size = vec2(1680.0, 600.0);
    let options = ConversationViewOptions::default();

    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.0, vec![]));
    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.1, vec![]));

    let (target_block, _, target_rect) = view.outline_state().last_row_rects()[2];
    let click_pos = target_rect.center();
    let _ = run_view_frame(
        &ctx,
        &mut view,
        &doc,
        size,
        options,
        raw_input(
            size,
            0.2,
            vec![
                Event::PointerMoved(click_pos),
                Event::PointerButton {
                    pos: click_pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                Event::PointerButton {
                    pos: click_pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        ),
    );
    for step in 1..=6 {
        let _ = run_view_frame(
            &ctx,
            &mut view,
            &doc,
            size,
            options,
            raw_input(size, 0.2 + f64::from(step) * 0.1, vec![]),
        );
    }
    // The message stops one `scroll_pad_top` below the top of the transcript,
    // so the block on the reading line is the target, not the first visible block.
    let header_rect = view.outline_state().last_header_rect().expect("header rect");
    let pad = header_rect.min.y - view.last_layout().scroll_rect.min.y;
    assert_eq!(view.virtual_list.block_at_reading_line(pad), Some(target_block));
    assert_eq!(view.outline_state().last_current_row(), Some(target_block));

    let (row0_block, row0_id, _) = view.outline_state().last_row_rects()[0];
    assert!(pad > 0.0);
    ctx.memory_mut(|mem| mem.request_focus(row0_id));
    let focus_out = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 1.0, vec![]));
    assert!(focus_out.outline_has_focus);
    assert_eq!(view.outline_state().last_focused_row(), Some(row0_block));
    let _ = run_view_frame(
        &ctx,
        &mut view,
        &doc,
        size,
        options,
        raw_input(
            size,
            1.1,
            vec![Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        ),
    );
    let mut out = super::ConversationViewOutput::default();
    for step in 1..=6 {
        out = run_view_frame(
            &ctx,
            &mut view,
            &doc,
            size,
            options,
            raw_input(size, 1.1 + f64::from(step) * 0.1, vec![]),
        );
    }
    assert!(out.first_visible_block.is_some());
    assert_eq!(view.virtual_list.block_at_reading_line(pad), Some(row0_block));
    assert_eq!(view.outline_state().last_current_row(), Some(row0_block));
}

#[test]
fn wheel_up_over_empty_outline_band_scrolls_transcript_and_leaves_tail() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let mut view = ConversationView::new(124);
    let agent_doc = |count: u64, revision: u64| ConversationDocument {
        blocks: (0..count)
            .map(|i| agent_block(i * 10 + 1, &format!("Agent note {i}: tide-pool checks pass.")))
            .collect(),
        revision,
        ..ConversationDocument::default()
    };
    let doc = agent_doc(40, 1);
    // Live output arrives on the same frame as the wheel.
    let grown_doc = agent_doc(43, 2);
    let size = vec2(1680.0, 500.0);
    let options = ConversationViewOptions::default();

    for frame in 0..3_u8 {
        let time = f64::from(frame) * 0.1;
        let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, time, vec![]));
    }
    assert_eq!(view.outline_state().row_count(), 0);
    assert!(view.is_following_tail());
    let offset_before = view.scroll_offset_y();
    assert!(offset_before > 100.0, "the fixture must overflow the viewport");

    let layout = text_layout(size.x, 1.0);
    let wide = wide_layout(size.x, &layout).expect("wide mode at 1680 pt");
    let over_outline_band = pos2(wide.outline_left + wide.outline_width * 0.5, size.y * 0.5);
    let _ = run_view_frame(
        &ctx,
        &mut view,
        &grown_doc,
        size,
        options,
        raw_input(
            size,
            0.3,
            vec![
                Event::PointerMoved(over_outline_band),
                Event::MouseWheel {
                    source: MouseWheelSource::Trackpad,
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0.0, 120.0),
                    phase: egui::TouchPhase::Move,
                    modifiers: Modifiers::NONE,
                },
            ],
        ),
    );
    for frame in 0..3_u8 {
        let time = 0.4 + f64::from(frame) * 0.1;
        let _ = run_view_frame(
            &ctx,
            &mut view,
            &grown_doc,
            size,
            options,
            raw_input(size, time, vec![]),
        );
    }

    assert!(
        !view.is_following_tail(),
        "a wheel up over the band of an outline with no rows must leave the tail"
    );
    assert!(view.scroll_offset_y() < offset_before - 10.0);
}

#[test]
fn current_outline_row_stays_in_view_after_text_size_change() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let mut view = ConversationView::new(323);
    let doc = make_doc(40, 1);
    let size = vec2(2600.0, 600.0);
    let options = ConversationViewOptions::default();
    let larger = ConversationViewOptions { zoom: 1.5, ..options };
    let over_column = pos2(size.x * 0.5, size.y * 0.5);

    let mut time = 0.0;
    for _ in 0..3 {
        let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, time, vec![]));
        time += 0.1;
    }
    for _ in 0..12 {
        let wheel = vec![
            Event::PointerMoved(over_column),
            Event::MouseWheel {
                source: MouseWheelSource::Trackpad,
                unit: MouseWheelUnit::Point,
                delta: vec2(0.0, 120.0),
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            },
        ];
        let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, time, wheel));
        time += 0.1;
    }
    for _ in 0..3 {
        let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, time, vec![]));
        time += 0.1;
    }
    assert!(
        view.outline_state().scroll_offset_y() > 0.0,
        "the outline must be scrolled before the text size change"
    );
    for _ in 0..4 {
        let _ = run_view_frame(&ctx, &mut view, &doc, size, larger, raw_input(size, time, vec![]));
        time += 0.1;
    }

    let outline = view.outline_state();
    let outline_rect = outline.last_outline_rect().expect("outline rect at 150 % text size");
    let current = outline.last_current_row().expect("current outline row");
    let current_rect = outline
        .last_row_rects()
        .iter()
        .find(|(block_id, _, _)| *block_id == current)
        .map(|(_, _, rect)| *rect)
        .expect("current outline row is painted");
    assert!(
        current_rect.min.y >= outline_rect.min.y - 0.5 && current_rect.max.y <= outline_rect.max.y + 0.5,
        "current row {current_rect:?} must stay inside the outline {outline_rect:?} after the text size change"
    );
}

#[test]
fn text_size_lays_out_only_nearby_turns_and_keeps_the_last_turn_visible() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let mut view = ConversationView::new(325);
    let mut doc = make_doc(2048, 1);
    for block in doc.blocks.iter_mut().step_by(4) {
        *block = person_block(block.id.line(), "Short");
    }
    let size = vec2(2200.0, 800.0);
    let mut time = 0.0;
    for zoom in [1.0, 1.5, 0.8, 1.0] {
        let options = ConversationViewOptions {
            zoom,
            ..Default::default()
        };
        view.outline_state_mut().reset_test_counters();
        let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, time, vec![]));
        time += 0.1;
        let outline = view.outline_state();
        let rect = outline.last_outline_rect().expect("wide outline");
        let rows = outline.last_row_rects();
        let (id, _, last) = rows.last().expect("visible rows");
        assert_eq!(*id, doc.blocks[doc.blocks.len() - 2].id);
        assert!(last.bottom() <= rect.bottom() + 0.5, "tail clipped at {zoom}");
        assert!(rows.windows(2).all(|pair| pair[0].2.bottom() < pair[1].2.top()));
        assert!(
            outline.galley_layouts() < 50,
            "at {zoom}, laid out {} rows for {} visible rows",
            outline.galley_layouts(),
            rows.len()
        );
        view.outline_state_mut().reset_test_counters();
        let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, time, vec![]));
        time += 0.1;
        assert_eq!(view.outline_state().galley_layouts(), 0);
    }
}

#[test]
fn scrolling_up_keeps_the_wheel_distance_when_new_turns_wrap() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let mut view = ConversationView::new(326);
    let doc = make_doc(80, 1);
    let size = vec2(1680.0, 500.0);
    let options = ConversationViewOptions::default();
    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.0, vec![]));
    let over = view.outline_state().last_outline_rect().expect("outline").center();
    view.outline_state_mut().reset_test_counters();
    for step in 1..=6 {
        let (id, _, before) = view.outline_state().last_row_rects()[0];
        let input = raw_input(size, f64::from(step) / 10.0, vec![Event::PointerMoved(over)]);
        let distance = 144.0;
        let _ = ctx
            .run_ui(input, |ui| {
                ui.input_mut(|input| input.smooth_scroll_delta.y = distance);
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    let _ = view.show(ui, &doc, options);
                });
            })
            .discard_textures();
        let (_, _, after) = view
            .outline_state()
            .last_row_rects()
            .iter()
            .find(|row| row.0 == id)
            .expect("old top row still in view");
        assert!(
            (after.top() - before.top() - distance).abs() < 0.5,
            "step {step} moved the row by {}",
            after.top() - before.top()
        );
    }
    assert!(
        view.outline_state().galley_layouts() > 0,
        "the wheel must expose new rows"
    );
    let (id, _, before) = view.outline_state().last_row_rects()[1];
    view.release_layout_cache();
    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, 0.8, vec![]));
    let (restored, _, after) = view.outline_state().last_row_rects()[1];
    assert_eq!(restored, id, "return to the panel must keep the outline position");
    assert!((before.top() - after.top()).abs() < 0.5);
}

#[test]
fn steady_and_pointer_only_frames_do_not_walk_all_outline_rows() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let mut view = ConversationView::new(324);
    let mut doc = make_doc(200, 1);
    let size = vec2(1680.0, 720.0);
    let options = ConversationViewOptions::default();
    let layout = text_layout(size.x, 1.0);
    let wide = wide_layout(size.x, &layout).expect("wide mode at 1680 pt");
    let over_outline = pos2(wide.outline_left + 40.0, size.y * 0.5);
    let over_column = pos2(wide.column_left + 40.0, size.y * 0.5);

    let mut time = 0.0;
    for _ in 0..3 {
        let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, time, vec![]));
        time += 0.1;
    }
    assert_eq!(view.outline_state().row_count(), 200);
    assert!(
        view.outline_state().row_span_rebuilds() >= 1,
        "the first frames must lay the rows out"
    );

    view.outline_state_mut().reset_test_counters();
    for frame in 0..12_u8 {
        let events = match frame {
            0..4 => vec![],
            4..8 => vec![Event::PointerMoved(over_outline + vec2(0.0, f32::from(frame)))],
            _ => vec![Event::PointerMoved(over_column + vec2(0.0, f32::from(frame)))],
        };
        let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, time, events));
        time += 0.1;
        let outline = view.outline_state();
        assert_eq!(
            outline.row_span_rebuilds(),
            0,
            "frame {frame}: a steady or pointer-only frame must not walk all rows"
        );
        assert_eq!(outline.galley_layouts(), 0, "frame {frame}: no galley layout");
        assert_eq!(
            outline.last_rows_visited(),
            outline.last_row_rects().len(),
            "frame {frame}: the paint pass must look only at the rows it paints"
        );
        assert!(
            outline.last_rows_visited() > 0 && outline.last_rows_visited() < 40,
            "frame {frame}: {} rows visited of 200",
            outline.last_rows_visited()
        );
    }

    doc.blocks.push(person_block(5000, "One more turn on revision 2."));
    doc.revision = 2;
    let _ = run_view_frame(&ctx, &mut view, &doc, size, options, raw_input(size, time, vec![]));
    assert_eq!(
        view.outline_state().row_span_rebuilds(),
        1,
        "a new revision rebuilds the row positions one time"
    );
    assert_eq!(view.outline_state().galley_layouts(), 1, "only the new row is laid out");
}

#[test]
fn view_columns_are_reused_only_for_the_same_width_and_text_size() {
    let given = ViewColumns::for_view(1680.0, 1.0);
    assert_eq!(ViewColumns::resolve(Some(given), 1680.0, 1.0, None), given);
    assert_eq!(
        ViewColumns::resolve(Some(given), 1000.0, 1.0, None),
        ViewColumns::for_view(1000.0, 1.0),
        "geometry of another width must not be used"
    );
    assert_eq!(
        ViewColumns::resolve(Some(given), 1680.0, 1.5, None),
        ViewColumns::for_view(1680.0, 1.5),
        "geometry of another text size must not be used"
    );
    assert_eq!(ViewColumns::resolve(None, 1680.0, 1.0, None), given);
    let layout = text_layout(1680.0, 1.0);
    assert_eq!(given.wide, wide_layout(1680.0, &layout));
    assert_eq!(given.column_left, column_bounds(1680.0, &layout).0);
}

/// The space of the outline opens only when there is a turn to list. An agent that started
/// without a message of the person would show an empty area at the left.
#[test]
fn text_has_the_space_of_the_outline_until_the_person_writes() {
    let mut view = ConversationView::new(77);
    let mut doc = make_doc(0, 1);
    doc.blocks
        .push(agent_block(1, "The survey started on its own schedule."));

    for (width, zoom) in [(320.0, 1.0), (1200.0, 1.0), (1680.0, 1.0), (5000.0, 1.0), (3400.0, 1.5)] {
        let columns = view.columns_for_document(&doc, HistoryExtentInput::default(), width, zoom);
        let side_pad = columns.layout.side_pad;
        assert_eq!(columns.wide, None, "{width} pt");
        assert!((columns.column_left - side_pad).abs() < 0.01, "{width} pt");
        assert!(
            (columns.layout.column_width - (width - 2.0 * side_pad)).abs() < 0.01,
            "{width} pt: {columns:?}"
        );
        let other = ViewColumns::resolve(Some(columns), width + 40.0, zoom, None);
        assert_eq!(other.wide, None, "another width keeps the choice for the outline");
        assert_eq!(ViewColumns::resolve(Some(columns), width, zoom, None), columns);
    }

    doc.blocks.push(person_block(3, "Count the north end again."));
    doc.revision = 2;
    let with_turn = view.columns_for_document(&doc, HistoryExtentInput::default(), 1680.0, 1.0);
    assert_eq!(with_turn, ViewColumns::for_view(1680.0, 1.0));

    doc.blocks.truncate(1);
    doc.revision = 3;
    assert_eq!(
        view.columns_for_document(&doc, HistoryExtentInput::default(), 1680.0, 1.0),
        with_turn,
        "a message that leaves the loaded part does not change the width"
    );

    // The agent prints its transcript again. The last page has no message of the person.
    let next = |has_more_above| HistoryExtentInput {
        history_generation: 1,
        has_more_above,
        ..HistoryExtentInput::default()
    };
    assert_eq!(
        view.columns_for_document(&doc, next(true), 1680.0, 1.0),
        with_turn,
        "a part of the new history does not prove that the person did not write"
    );
    assert_eq!(
        view.columns_for_document(&doc, next(false), 1680.0, 1.0).wide,
        None,
        "a complete new history without a message has no outline"
    );
}

/// The first message opens the outline in the painted view and moves the text column one time.
#[test]
fn first_message_opens_the_outline_in_the_painted_view() {
    let ctx = Context::default();
    let mut view = ConversationView::new(78);
    let mut doc = make_doc(0, 1);
    doc.blocks
        .push(agent_block(1, "The survey started on its own schedule."));
    let size = vec2(1680.0, 900.0);
    let paint = |view: &mut ConversationView, doc: &ConversationDocument, time: f64| {
        let columns = view.columns_for_document(doc, HistoryExtentInput::default(), size.x, 1.0);
        let options = ConversationViewOptions {
            columns: Some(columns),
            ..ConversationViewOptions::default()
        };
        let _ = run_view_frame(&ctx, view, doc, size, options, raw_input(size, time, vec![]));
        columns.layout.column_width
    };
    let before = paint(&mut view, &doc, 0.0);
    assert!(view.outline_state().last_outline_rect().is_none());

    doc.blocks.push(person_block(3, "Count the north end again."));
    doc.revision = 2;
    let after = paint(&mut view, &doc, 0.1);
    assert!(view.outline_state().last_outline_rect().is_some());
    assert!(
        before > after + 200.0,
        "column {before} before the message, {after} after it"
    );
}
