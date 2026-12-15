use egui::{
    Context, Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, RawInput, Rect, Vec2, pos2,
    vec2,
};
use horizon_conversation::{
    Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node, OUTLINE_ROW_MAX_CHARS, StatusLine,
    sanitize_outline_row_text,
};

use super::style::{
    COLUMN_EM, MAX_COLUMN_EM, OUTLINE_EM, OUTLINE_GAP_EM, STAGE_MAX_EM, ViewColumns, column_bounds, text_layout,
    wide_layout,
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
fn wide_layout_matches_section_1_table_and_steps() {
    for w in [0.0_f32, 600.0, 936.0, 1088.0, f32::NAN, f32::INFINITY] {
        let layout = text_layout(w, 1.0);
        assert!(wide_layout(w, &layout).is_none(), "width {w} should not be wide");
    }

    let expected = [
        (1089.0_f32, 27.0_f32, 261.0_f32, 342.0_f32, 720.0_f32, 720.0_f32),
        (1100.0, 29.75, 261.0, 344.75, 725.5, 728.25),
        (1450.0, 117.25, 261.0, 432.25, 900.5, 990.75),
        (1680.0, 196.5, 261.0, 511.5, 972.0, 1080.0),
        (1816.0, 264.5, 261.0, 579.5, 972.0, 1080.0),
        (2400.0, 556.5, 261.0, 871.5, 972.0, 1080.0),
    ];
    for (w, o_left, o_w, c_left, c_w, stage_w) in expected {
        let layout = text_layout(w, 1.0);
        let wide = wide_layout(w, &layout).unwrap_or_else(|| panic!("width {w} must be wide"));
        assert!(
            (wide.outline_left - o_left).abs() < 1e-3,
            "w={w}: outline_left={}",
            wide.outline_left
        );
        assert!(
            (wide.outline_width - o_w).abs() < 1e-3,
            "w={w}: outline_width={}",
            wide.outline_width
        );
        assert!(
            (wide.column_left - c_left).abs() < 1e-3,
            "w={w}: column_left={}",
            wide.column_left
        );
        assert!(
            (wide.column_width - c_w).abs() < 1e-3,
            "w={w}: column_width={}",
            wide.column_width
        );
        assert!(
            (wide.stage_width - stage_w).abs() < 1e-3,
            "w={w}: stage_width={}",
            wide.stage_width
        );
        assert!(
            (wide.column_left - (wide.outline_left + (OUTLINE_EM + OUTLINE_GAP_EM) * layout.body_size)).abs() < 1e-3
        );
    }

    // 80 %: body_size = 14.5 -> step = 60.5 * 14.5 = 877.25 (936 is wide).
    assert!(wide_layout(877.0, &text_layout(877.0, 0.8)).is_none());
    assert!(wide_layout(877.25, &text_layout(877.25, 0.8)).is_some());
    assert!(wide_layout(936.0, &text_layout(936.0, 0.8)).is_some());

    // 150 %: body_size = 27.0 -> step = 60.5 * 27.0 = 1633.5.
    assert!(wide_layout(1633.0, &text_layout(1633.0, 1.5)).is_none());
    assert!(wide_layout(1634.0, &text_layout(1634.0, 1.5)).is_some());

    // 200 %: body_size = 36.0 -> step = 60.5 * 36.0 = 2178.0.
    assert!(wide_layout(2177.0, &text_layout(2177.0, 2.0)).is_none());
    assert!(wide_layout(2178.0, &text_layout(2178.0, 2.0)).is_some());
}

#[test]
fn wide_layout_shares_extra_width_and_keeps_columns_in_bounds() {
    for factor in [0.8, 1.0, 1.25, 1.5, 2.0] {
        let mut prev: Option<super::style::WideLayout> = None;
        for w in 680_u16..=3200 {
            let width = f32::from(w);
            let layout = text_layout(width, factor);
            let Some(wide) = wide_layout(width, &layout) else {
                assert!(width < 60.5 * layout.body_size);
                continue;
            };
            assert_eq!(wide.column_width, layout.column_width);
            assert!(wide.column_width >= COLUMN_EM * layout.body_size);
            assert!(wide.column_width <= MAX_COLUMN_EM * layout.body_size);
            assert!(wide.stage_width >= wide.column_width);
            assert!(wide.stage_width <= STAGE_MAX_EM * layout.body_size);
            assert!(wide.column_left + wide.stage_width <= width - layout.side_pad);
            assert_eq!(wide.outline_left, width - wide.column_left - wide.column_width);
            if let Some(p) = prev {
                assert!(wide.outline_left >= p.outline_left);
                assert!(wide.column_left >= p.column_left);
                assert!(wide.column_width >= p.column_width);
                assert!(wide.stage_width >= p.stage_width);
            }
            prev = Some(wide);
        }
        assert_eq!(
            prev.map(|w| w.column_width),
            Some(MAX_COLUMN_EM * text_layout(3200.0, factor).body_size)
        );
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
fn step_from_1088_to_1089_moves_x_only_with_zero_prose_relayout_and_stable_anchor() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let mut view = ConversationView::new(77);
    let doc = make_doc(20, 1);
    let options = ConversationViewOptions::default();
    let size_1088 = vec2(1088.0, 700.0);
    let size_1089 = vec2(1089.0, 700.0);

    let _ = run_view_frame(
        &ctx,
        &mut view,
        &doc,
        size_1088,
        options,
        raw_input(size_1088, 0.0, vec![]),
    );
    let mid_block = doc.blocks[20].id;
    assert_eq!(
        view.scroll_to_block(mid_block, super::BlockAlign::Top),
        ScrollToBlock::Scheduled
    );
    let _ = run_view_frame(
        &ctx,
        &mut view,
        &doc,
        size_1088,
        options,
        raw_input(size_1088, 0.1, vec![]),
    );
    let out_before = run_view_frame(
        &ctx,
        &mut view,
        &doc,
        size_1088,
        options,
        raw_input(size_1088, 0.2, vec![]),
    );
    let scroll_before = view.scroll_offset_y();
    let height_before = out_before.total_height;
    let first_before = out_before.first_visible_block;
    let col_before = view.last_layout().column_rect.expect("col at 1088");
    assert!(view.outline_state().last_outline_rect().is_none());

    let out_after = run_view_frame(
        &ctx,
        &mut view,
        &doc,
        size_1089,
        options,
        raw_input(size_1089, 0.3, vec![]),
    );
    let col_after = view.last_layout().column_rect.expect("col at 1089");

    assert!((col_before.min.x - 184.0).abs() <= 1.0);
    assert!((col_after.min.x - 342.0).abs() <= 1.0);
    assert!((col_after.width() - col_before.width()).abs() <= 0.5);
    assert_eq!(
        view.last_frame_shaped_galleys(),
        0,
        "no prose galley may be laid out again at the step"
    );
    assert!(
        (out_after.total_height - height_before).abs() <= 0.5,
        "no block height may change at the step"
    );
    assert_eq!(out_after.first_visible_block, first_before);
    assert!((view.scroll_offset_y() - scroll_before).abs() <= 0.5);
    assert!(view.outline_state().last_outline_rect().is_some());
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
    let size = vec2(1450.0, 720.0);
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
    let size = vec2(1450.0, 500.0);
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
    let size = vec2(1450.0, 500.0);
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
    let has_selection = ctx
        .plugin::<egui::text_selection::LabelSelectionState>()
        .lock()
        .has_selection();
    assert!(!has_selection);
}

#[test]
fn outline_click_and_keyboard_scroll_to_turn_and_current_row_follows_scroll() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let mut view = ConversationView::new(321);
    let doc = make_doc(15, 1);
    let size = vec2(1450.0, 600.0);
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
    let size = vec2(1450.0, 500.0);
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
    let wide = wide_layout(size.x, &layout).expect("wide mode at 1450 pt");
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
    let size = vec2(1900.0, 600.0);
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
fn steady_and_pointer_only_frames_do_not_walk_all_outline_rows() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let mut view = ConversationView::new(324);
    let mut doc = make_doc(200, 1);
    let size = vec2(1450.0, 720.0);
    let options = ConversationViewOptions::default();
    let layout = text_layout(size.x, 1.0);
    let wide = wide_layout(size.x, &layout).expect("wide mode at 1450 pt");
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
    let given = ViewColumns::for_view(1450.0, 1.0);
    assert_eq!(ViewColumns::resolve(Some(given), 1450.0, 1.0, None), given);
    assert_eq!(
        ViewColumns::resolve(Some(given), 1000.0, 1.0, None),
        ViewColumns::for_view(1000.0, 1.0),
        "geometry of another width must not be used"
    );
    assert_eq!(
        ViewColumns::resolve(Some(given), 1450.0, 1.5, None),
        ViewColumns::for_view(1450.0, 1.5),
        "geometry of another text size must not be used"
    );
    assert_eq!(ViewColumns::resolve(None, 1450.0, 1.0, None), given);
    let layout = text_layout(1450.0, 1.0);
    assert_eq!(given.wide, wide_layout(1450.0, &layout));
    assert_eq!(given.column_left, column_bounds(1450.0, &layout).0);
}
