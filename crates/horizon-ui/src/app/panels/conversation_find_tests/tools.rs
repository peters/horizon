//! Tool-call find tests (C2-C5, C7): Tools chip and count-drop layout at
//! 620/640 pt, open-run occurrence order, closed-run badge & painted-count
//! suppression, `find_open` open/close/dismissal/height invalidation, and
//! zero-byte safety with a permission card open.

use std::collections::HashMap;

use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, Vec2, pos2};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node, ToolCall};
use horizon_core::{FindCounts, FindQuery, count_matches};

use super::{key_press, linux_ctrl, settle_find_worker, setup_find_app, step_frame, take_writes};
use crate::app::HorizonApp;
use crate::app::bootstrap::configure_fonts;
use horizon_core::PanelId;

fn set_find_query(app: &mut HorizonApp, panel_id: PanelId, query: &str) {
    app.panel_render_caches
        .conversation_finds
        .entry(panel_id)
        .or_default()
        .set_query_for_test(query);
}
use crate::conversation_view::find::{FindGalleyCache, FindMatchTarget, FindPaint, FindScope, Occurrence};
use crate::conversation_view::find_bar::{
    FIND_BAR_HEIGHT_NARROW, FIND_BAR_HEIGHT_WIDE, FIND_BAR_NARROW_THRESHOLD, FIND_WELL_MIN_WIDTH, FindBarIds,
    FindBarInput, FindCounterText, find_bar_height, is_find_bar_narrow, show_find_bar,
};
use crate::conversation_view::find_tool_badge::{ToolBadgeCache, format_tool_badge_text};
use crate::conversation_view::{ConversationView, ConversationViewOptions};

fn inline(text: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }
}

fn tool_run_transcript() -> Vec<u8> {
    // Claude transcript with prose above, a 3-call tool run containing 3 `hash`
    // matches (1 argument + 2 preview lines), and prose below.
    concat!(
        "\u{276f} Check the hash pipeline in tide-pool.\r\n\r\n",
        "\u{23fa} Prose above with hash once.\r\n\r\n",
        "\u{23fa} Read(src/hash_util.rs)\r\n",
        "  \u{23bf}  fn compute_hash() -> u64\r\n",
        "\u{23fa} Grep(tide-pool)\r\n",
        "  \u{23bf}  matched hash in ledger.rs\r\n",
        "\u{23fa} Bash(cargo test)\r\n",
        "  \u{23bf}  all ok\r\n\r\n",
        "\u{23fa} Prose below with hash once.\r\n"
    )
    .as_bytes()
    .to_vec()
}

fn permission_card_tool_transcript() -> Vec<u8> {
    concat!(
        "\u{276f} Run the build.\r\n\r\n",
        "\u{23fa} Read(src/hash_util.rs)\r\n",
        "  \u{23bf}  hash line one\r\n\r\n",
        "Do you want to proceed?\r\n",
        "\u{276f} 1. Yes\r\n",
        "  2. No\r\n"
    )
    .as_bytes()
    .to_vec()
}

fn run_egui(ctx: &egui::Context, f: impl FnMut(&mut egui::Ui)) {
    let mut out = ctx.run_ui(egui::RawInput::default(), f);
    out.textures_delta.clear();
}

fn render_bar_at_width(view_width: f32, by_role: [u32; 4]) -> crate::conversation_view::find_bar::FindBarOutput {
    let ctx = egui::Context::default();
    ctx.set_fonts(configure_fonts());
    let counts = FindCounts {
        revision: 1,
        blocks: Vec::new(),
        by_role,
    };
    let narrow = is_find_bar_narrow(view_width);
    let bar_h = find_bar_height(view_width);
    // Match panel_head_band_rect / panel_head_band_content_x geometry:
    // panel_width = view_width + 2 * PANEL_PADDING (16), head content inset = 16 each side.
    let panel_w = view_width + 16.0;
    let bar_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(panel_w, bar_h));
    let content_left_x = 16.0;
    let content_right_x = panel_w - 16.0;
    let mut query = "hash".to_owned();
    let mut match_case = false;
    let mut out = None;
    run_egui(&ctx, |ui| {
        let input = FindBarInput {
            ids: FindBarIds::for_panel(1),
            interactive: true,
            narrow,
            content_left_x,
            content_right_x,
            focus_field: false,
            select_all: false,
            counter: FindCounterText::Position { current: 1, total: 10 },
            counts: Some(&counts),
            older_history_unsearched: false,
        };
        out = Some(show_find_bar(
            ui,
            bar_rect,
            &mut query,
            &mut match_case,
            FindScope::All,
            &input,
        ));
    });
    out.expect("bar rendered")
}

#[test]
fn find_bar_620_and_640_chip_count_drop_and_well_minimum() {
    assert!((FIND_BAR_NARROW_THRESHOLD - 620.0).abs() < f32::EPSILON);
    assert!((FIND_WELL_MIN_WIDTH - 140.0).abs() < f32::EPSILON);
    assert!(is_find_bar_narrow(600.0));
    assert!(!is_find_bar_narrow(620.0));
    assert!((find_bar_height(600.0) - FIND_BAR_HEIGHT_NARROW).abs() < f32::EPSILON);
    assert!((find_bar_height(620.0) - FIND_BAR_HEIGHT_WIDE).abs() < f32::EPSILON);

    // At 620 pt with counts of 10 in each chip (All=40, or small 2-digit counts):
    // counts show and well >= 140 pt.
    let at_620_tens = render_bar_at_width(620.0, [2, 3, 2, 3]);
    assert_eq!(at_620_tens.chips_drawn_count, 5);
    assert!(
        at_620_tens.chips_show_counts,
        "counts of 10/small 2-digit must show at 620 pt"
    );
    assert!(
        at_620_tens.well_rect.width() >= FIND_WELL_MIN_WIDTH,
        "well width {:.1} must be >= 140 pt",
        at_620_tens.well_rect.width()
    );

    // Also test counts of 10 in each role (All=40, You=10, Agent=10, Code=10, Tools=10).
    let at_620_each_ten = render_bar_at_width(620.0, [10, 10, 10, 10]);
    assert_eq!(at_620_each_ten.chips_drawn_count, 5);
    assert!(
        at_620_each_ten.chips_show_counts,
        "counts of 10 in each role must show at 620 pt"
    );
    assert!(
        at_620_each_ten.well_rect.width() >= FIND_WELL_MIN_WIDTH,
        "well width {:.1} must be >= 140 pt",
        at_620_each_ten.well_rect.width()
    );

    // At 620 pt with counts of 88 and a four-digit count: labels only, all 5 chips drawn, well >= 140 pt.
    let at_620_large = render_bar_at_width(620.0, [1000, 88, 88, 88]);
    assert_eq!(at_620_large.chips_drawn_count, 5);
    assert!(
        !at_620_large.chips_show_counts,
        "large counts at 620 pt must drop counts to labels only"
    );
    assert!(
        at_620_large.well_rect.width() >= FIND_WELL_MIN_WIDTH,
        "well width {:.1} must be >= 140 pt when labels only",
        at_620_large.well_rect.width()
    );

    // At 640 pt with counts of 88 in each role (All=352, You=88, Agent=88, Code=88, Tools=88): counts show.
    let at_640_88 = render_bar_at_width(640.0, [88, 88, 88, 88]);
    assert_eq!(at_640_88.chips_drawn_count, 5);
    assert!(at_640_88.chips_show_counts, "counts of 88 must show at 640 pt");
    assert!(
        at_640_88.well_rect.width() >= FIND_WELL_MIN_WIDTH,
        "well width {:.1} must be >= 140 pt at 640 pt",
        at_640_88.well_rect.width()
    );

    // Two-row narrow mode at 380 pt still draws all 5 chips (dropping counts when needed).
    let at_380 = render_bar_at_width(380.0, [100, 100, 100, 100]);
    assert_eq!(at_380.chips_drawn_count, 5);
}

#[test]
fn badge_text_formats_singular_and_plural() {
    assert_eq!(format_tool_badge_text(1), "1 match");
    assert_eq!(format_tool_badge_text(3), "3 matches");
    assert_eq!(format_tool_badge_text(200), "200 matches");
}

#[test]
fn closed_tool_run_reports_no_painted_count_shows_badge_and_hides_in_code_scope() {
    let ctx = egui::Context::default();
    ctx.set_fonts(configure_fonts());
    let tool_id = BlockId::new(20);
    let doc = ConversationDocument {
        has_conversation_form: true,
        revision: 1,
        blocks: vec![
            Block {
                id: BlockId::new(10),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![inline("prose hash above")])]),
            },
            Block {
                id: tool_id,
                body: BlockBody::ToolRun(vec![ToolCall {
                    name: "Read".to_owned(),
                    argument: "src/hash.rs".to_owned(),
                    preview: vec!["hash line 1".to_owned(), "hash line 2".to_owned()],
                }]),
            },
        ],
        status: None,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    let query = FindQuery::new("hash", false).expect("valid query");
    let counts = count_matches(&doc, &query, true);
    assert_eq!(counts.by_role, [0, 1, 0, 3]);

    let mut view = ConversationView::new(1);
    let mut galley_cache = FindGalleyCache::default();
    let mut painted_counts = HashMap::new();
    let mut tool_badges = ToolBadgeCache::default();
    tool_badges.sync_counts(Some(&counts));

    let vp = Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 500.0));
    let mut badges_all = Vec::new();
    run_egui(&ctx, |ui| {
        ui.scope_builder(egui::UiBuilder::new().max_rect(vp), |ui| {
            let mut fp = FindPaint::new(
                &query,
                FindScope::All,
                1,
                Some(FindMatchTarget {
                    block_id: BlockId::new(10),
                    occurrence: Occurrence::Index(0),
                }),
                false,
                &mut galley_cache,
                &mut painted_counts,
                &mut tool_badges,
                None,
                vp,
                14.0,
            );
            let mut painter = crate::conversation_view::PlaceholderEmbedPainter;
            let _ = view.show_with_embeds_and_find(
                ui,
                &doc,
                ConversationViewOptions::default(),
                &mut painter,
                Some(&mut fp),
                None,
            );
            badges_all = fp.painted_tool_badges.clone();
        });
    });

    assert_eq!(
        painted_counts.get(&tool_id),
        None,
        "closed tool run must report no painted count so worker count (3) stays authority"
    );
    assert_eq!(badges_all, vec![(tool_id, 3, false)]);

    // In Code scope, no badge is painted on the closed tool run.
    let mut badges_code = Vec::new();
    run_egui(&ctx, |ui| {
        ui.scope_builder(egui::UiBuilder::new().max_rect(vp), |ui| {
            let mut fp = FindPaint::new(
                &query,
                FindScope::Code,
                1,
                None,
                false,
                &mut galley_cache,
                &mut painted_counts,
                &mut tool_badges,
                None,
                vp,
                14.0,
            );
            let mut painter = crate::conversation_view::PlaceholderEmbedPainter;
            let _ = view.show_with_embeds_and_find(
                ui,
                &doc,
                ConversationViewOptions::default(),
                &mut painter,
                Some(&mut fp),
                None,
            );
            badges_code = fp.painted_tool_badges.clone();
        });
    });
    assert!(badges_code.is_empty(), "Code scope must show no badge on tool run");
}

#[test]
fn open_tool_run_occurrence_order_matches_engine() {
    let ctx = egui::Context::default();
    ctx.set_fonts(configure_fonts());
    let tool_id = BlockId::new(20);
    let doc = ConversationDocument {
        has_conversation_form: true,
        revision: 1,
        blocks: vec![Block {
            id: tool_id,
            body: BlockBody::ToolRun(vec![
                ToolCall {
                    name: "HashRead".to_owned(),
                    argument: "src/hash.rs".to_owned(),
                    preview: vec!["preview hash 1".to_owned()],
                },
                ToolCall {
                    name: "Bash".to_owned(),
                    argument: String::new(),
                    preview: vec!["preview hash 2".to_owned()],
                },
            ]),
        }],
        status: None,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    let query = FindQuery::new("hash", false).expect("valid query");
    let counts = count_matches(&doc, &query, true);
    assert_eq!(counts.by_role, [0, 0, 0, 4]);

    let mut view = ConversationView::new(2);
    let mut galley_cache = FindGalleyCache::default();
    let mut painted_counts = HashMap::new();
    let mut tool_badges = ToolBadgeCache::default();
    tool_badges.sync_counts(Some(&counts));
    let vp = Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 500.0));

    // Check each occurrence 0..4 produces an increasing vertical position in paint order.
    let mut prev_y = -1.0_f32;
    for occ in 0..4u16 {
        let mut match_rect = None;
        run_egui(&ctx, |ui| {
            ui.scope_builder(egui::UiBuilder::new().max_rect(vp), |ui| {
                let mut fp = FindPaint::new(
                    &query,
                    FindScope::All,
                    1,
                    Some(FindMatchTarget {
                        block_id: tool_id,
                        occurrence: Occurrence::Index(occ),
                    }),
                    false,
                    &mut galley_cache,
                    &mut painted_counts,
                    &mut tool_badges,
                    Some(tool_id),
                    vp,
                    14.0,
                );
                let mut painter = crate::conversation_view::PlaceholderEmbedPainter;
                let _ = view.show_with_embeds_and_find(
                    ui,
                    &doc,
                    ConversationViewOptions::default(),
                    &mut painter,
                    Some(&mut fp),
                    None,
                );
                match_rect = fp.current_match_rect;
            });
        });
        assert_eq!(painted_counts.get(&tool_id), Some(&4));
        let rect = match_rect.unwrap_or_else(|| panic!("occurrence {occ} must paint current match rect"));
        // Occurrence 0 (name) and 1 (argument) share row 1; 2 and 3 are strictly lower.
        assert!(
            rect.min.y >= prev_y - 1.0,
            "occurrence {occ} y={:.1} must not move above previous y={:.1}",
            rect.min.y,
            prev_y
        );
        prev_y = rect.min.y;
    }
}

#[test]
fn enter_opens_and_closes_tool_run_shift_enter_enters_at_last_and_user_open_stays_open() {
    let replay = tool_run_transcript();
    let (_temp, ctx, mut app, panel_id, _writes, mut clock) = setup_find_app(&replay, [936.0, 680.0]);

    // Identify the tool run block in the parsed document.
    let doc = app
        .board
        .panel(panel_id)
        .expect("panel")
        .conversation()
        .current()
        .expect("doc");
    let tool_id = doc
        .blocks
        .iter()
        .find(|b| matches!(b.body, BlockBody::ToolRun(_)))
        .expect("tool run block")
        .id;

    // Open find bar and search `hash`.
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    set_find_query(&mut app, panel_id, "hash");
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    settle_find_worker(&ctx, &mut app, &mut clock);

    let counts = app.panel_render_caches.conversation_finds[&panel_id]
        .counts()
        .expect("counts")
        .clone();
    assert_eq!(counts.by_role[3], 3, "tool run must have 3 matches");

    // Step with Enter until current enters the tool run.
    for _ in 0..8 {
        if app.panel_render_caches.conversation_finds[&panel_id]
            .current()
            .is_some_and(|t| t.block_id == tool_id)
        {
            break;
        }
        let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    let find_state = &app.panel_render_caches.conversation_finds[&panel_id];
    assert_eq!(
        find_state.current(),
        Some(FindMatchTarget {
            block_id: tool_id,
            occurrence: Occurrence::Index(0),
        })
    );
    assert_eq!(find_state.find_open_tool_run(), Some(tool_id));
    assert!(
        !app.panel_render_caches.conversation_views[&panel_id].is_tool_run_expanded(tool_id, false),
        "find_open must not mutate user's toggled_tool_runs"
    );

    // Press Enter 3 more times to step through matches 1, 2, and leave the tool run.
    for expected_occ in [1u16, 2u16] {
        let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        let find_state = &app.panel_render_caches.conversation_finds[&panel_id];
        assert_eq!(
            find_state.current(),
            Some(FindMatchTarget {
                block_id: tool_id,
                occurrence: Occurrence::Index(expected_occ),
            })
        );
        assert_eq!(find_state.find_open_tool_run(), Some(tool_id));
    }

    // 4th Enter leaves the tool run -> find_open becomes None and run closes.
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let find_state = &app.panel_render_caches.conversation_finds[&panel_id];
    assert_ne!(find_state.current().map(|t| t.block_id), Some(tool_id));
    assert_eq!(find_state.find_open_tool_run(), None);

    // Shift+Enter from below re-opens the tool run at its last match (index 2).
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![key_press(Key::Enter, Modifiers::SHIFT)],
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let find_state = &app.panel_render_caches.conversation_finds[&panel_id];
    assert_eq!(
        find_state.current(),
        Some(FindMatchTarget {
            block_id: tool_id,
            occurrence: Occurrence::Index(2),
        })
    );
    assert_eq!(find_state.find_open_tool_run(), Some(tool_id));
}

#[expect(
    clippy::too_many_arguments,
    reason = "test helper for rendering one frame with optional find_open"
)]
fn render_above_view_frame(
    ctx: &egui::Context,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    vp: Rect,
    find_open: Option<BlockId>,
    query: &FindQuery,
    galley_cache: &mut FindGalleyCache,
    painted_counts: &mut HashMap<BlockId, u16>,
    tool_badges: &mut ToolBadgeCache,
) -> Option<BlockId> {
    let mut first_visible = None;
    let mut painter = crate::conversation_view::PlaceholderEmbedPainter;
    run_egui(ctx, |ui| {
        ui.scope_builder(egui::UiBuilder::new().max_rect(vp), |ui| {
            let mut fp_storage = find_open.map(|tool_id| {
                FindPaint::new(
                    query,
                    FindScope::All,
                    1,
                    Some(FindMatchTarget {
                        block_id: tool_id,
                        occurrence: Occurrence::Index(0),
                    }),
                    false,
                    galley_cache,
                    painted_counts,
                    tool_badges,
                    Some(tool_id),
                    vp,
                    14.0,
                )
            });
            let out = view.show_with_embeds_and_find(
                ui,
                doc,
                ConversationViewOptions::default(),
                &mut painter,
                fp_storage.as_mut(),
                None,
            );
            first_visible = out.first_visible_block;
        });
    });
    first_visible
}

#[test]
fn find_open_change_invalidates_heights_and_closing_above_viewport_keeps_first_visible_block() {
    let ctx = egui::Context::default();
    ctx.set_fonts(configure_fonts());
    let tool_id = BlockId::new(10);
    let mut blocks = vec![Block {
        id: tool_id,
        body: BlockBody::ToolRun(
            (0..12)
                .map(|i| ToolCall {
                    name: format!("Tool{i}"),
                    argument: format!("arg_{i}.rs"),
                    preview: vec![format!("hash output {i} line 1"), format!("hash output {i} line 2")],
                })
                .collect(),
        ),
    }];
    for i in 1..=25u64 {
        blocks.push(Block {
            id: BlockId::new(100 + i * 10),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![inline(&format!(
                "Paragraph {i}: tide-pool verification line with enough words to take height."
            ))])]),
        });
    }
    let doc = ConversationDocument {
        has_conversation_form: true,
        revision: 1,
        blocks,
        status: None,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    let mut view = ConversationView::new(9);
    let vp = Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 420.0));
    let query = FindQuery::new("hash", false).expect("valid query");
    let counts = count_matches(&doc, &query, true);
    let mut galley_cache = FindGalleyCache::default();
    let mut painted_counts = HashMap::new();
    let mut tool_badges = ToolBadgeCache::default();
    tool_badges.sync_counts(Some(&counts));

    // Render with tool_id held open by find, then scroll down so tool_id is above the viewport.
    for _ in 0..3 {
        let _ = render_above_view_frame(
            &ctx,
            &mut view,
            &doc,
            vp,
            Some(tool_id),
            &query,
            &mut galley_cache,
            &mut painted_counts,
            &mut tool_badges,
        );
    }
    let _ = view.scroll_to_block(BlockId::new(200), crate::conversation_view::BlockAlign::Center);
    let mut before_first = None;
    for _ in 0..3 {
        before_first = render_above_view_frame(
            &ctx,
            &mut view,
            &doc,
            vp,
            Some(tool_id),
            &query,
            &mut galley_cache,
            &mut painted_counts,
            &mut tool_badges,
        );
    }
    assert_ne!(before_first, Some(tool_id), "tool_id must be above the viewport");

    // Close find (find_open = None) -> tool_id collapses above the viewport.
    let mut after_first = None;
    for _ in 0..2 {
        after_first = render_above_view_frame(
            &ctx,
            &mut view,
            &doc,
            vp,
            None,
            &query,
            &mut galley_cache,
            &mut painted_counts,
            &mut tool_badges,
        );
    }
    assert_eq!(
        after_first, before_first,
        "closing a find_open tool run above the viewport must keep first_visible_block unchanged"
    );
}

#[test]
fn enter_opening_tool_run_and_escape_with_permission_card_write_zero_bytes() {
    let replay = permission_card_tool_transcript();
    let (_temp, ctx, mut app, panel_id, writes, mut clock) = setup_find_app(&replay, [936.0, 680.0]);

    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    set_find_query(&mut app, panel_id, "hash");
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    settle_find_worker(&ctx, &mut app, &mut clock);
    let _ = take_writes(&writes);

    // Press Enter in the find field (opening the tool run) and then Escape (closing the bar).
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![key_press(Key::Escape, Modifiers::NONE)],
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());

    assert!(
        take_writes(&writes).is_empty(),
        "Enter opening a tool run and Escape closing the bar must write zero bytes to the PTY"
    );
    assert!(
        !app.panel_render_caches.conversation_finds[&panel_id].is_open(),
        "bar must be closed after Escape"
    );
    assert!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .is_none_or(|c| c.draft.is_empty()),
        "composer draft must stay empty"
    );
}

#[test]
fn click_dismisses_find_open_shows_solid_badge_and_enter_reopens() {
    let replay = tool_run_transcript();
    let (_temp, ctx, mut app, panel_id, _writes, mut clock) = setup_find_app(&replay, [936.0, 680.0]);
    let doc = app
        .board
        .panel(panel_id)
        .expect("panel")
        .conversation()
        .current()
        .expect("doc");
    let tool_id = doc
        .blocks
        .iter()
        .find(|b| matches!(b.body, BlockBody::ToolRun(_)))
        .expect("tool run block")
        .id;

    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    set_find_query(&mut app, panel_id, "hash");
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    settle_find_worker(&ctx, &mut app, &mut clock);

    // Switch to Tools scope so current immediately lands on the tool run and opens it.
    app.panel_render_caches
        .conversation_finds
        .get_mut(&panel_id)
        .expect("find state")
        .set_scope_for_test(FindScope::Tools);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert_eq!(
        app.panel_render_caches.conversation_finds[&panel_id].find_open_tool_run(),
        Some(tool_id)
    );

    // Simulate clicking the tool run header row by finding the `"3 tool calls"` painted text position.
    let out = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let header_pos = out
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.job.text.contains("3 tool calls") => {
                Some(text.pos + pos2(10.0, 6.0).to_vec2())
            }
            _ => None,
        })
        .expect("3 tool calls header must be painted");

    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![
            Event::PointerMoved(header_pos),
            Event::PointerButton {
                pos: header_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerButton {
                pos: header_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());

    let find_state = &app.panel_render_caches.conversation_finds[&panel_id];
    assert_eq!(find_state.find_open_tool_run(), None, "click must dismiss find_open");
    assert!(
        !app.panel_render_caches.conversation_views[&panel_id].is_tool_run_expanded(tool_id, false),
        "dismissal must not mark run as user-expanded"
    );
    assert_eq!(
        find_state.painted_tool_badges(),
        &[(tool_id, 3, true)],
        "dismissed run holding current match must show solid current badge"
    );

    // Focus the find field and press Enter -> clears dismissal and reopens the tool run.
    let field_id = FindBarIds::for_panel(panel_id.0).field;
    ctx.memory_mut(|m| m.request_focus(field_id));
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let find_state = &app.panel_render_caches.conversation_finds[&panel_id];
    assert_eq!(
        find_state.find_open_tool_run(),
        Some(tool_id),
        "Enter must clear dismissal and reopen the tool run"
    );
}

#[test]
fn user_opened_tool_run_stays_open_after_current_match_leaves() {
    let replay = tool_run_transcript();
    let (_temp, ctx, mut app, panel_id, _writes, mut clock) = setup_find_app(&replay, [936.0, 680.0]);
    let doc = app
        .board
        .panel(panel_id)
        .expect("panel")
        .conversation()
        .current()
        .expect("doc");
    let tool_id = doc
        .blocks
        .iter()
        .find(|b| matches!(b.body, BlockBody::ToolRun(_)))
        .expect("tool run block")
        .id;

    // Click the closed tool run header BEFORE opening find so the user opens it.
    let out = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let header_pos = out
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.job.text.contains("3 tool calls") => {
                Some(text.pos + pos2(10.0, 6.0).to_vec2())
            }
            _ => None,
        })
        .expect("3 tool calls header must be painted");
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![
            Event::PointerMoved(header_pos),
            Event::PointerButton {
                pos: header_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerButton {
                pos: header_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert!(
        app.panel_render_caches.conversation_views[&panel_id].is_tool_run_expanded(tool_id, false),
        "user click must expand tool run"
    );

    // Search `hash`, step through the tool run and past it.
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    set_find_query(&mut app, panel_id, "hash");
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    settle_find_worker(&ctx, &mut app, &mut clock);

    let field_id = FindBarIds::for_panel(panel_id.0).field;
    for _ in 0..8 {
        ctx.memory_mut(|m| m.request_focus(field_id));
        let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    assert!(
        app.panel_render_caches.conversation_views[&panel_id].is_tool_run_expanded(tool_id, false),
        "user-opened tool run must stay expanded after find moves past it"
    );
}

#[test]
fn find_field_keys_and_close_space_leave_composer_draft_height_and_pty_unchanged() {
    let replay = tool_run_transcript();
    let (_temp, ctx, mut app, panel_id, writes, mut clock) = setup_find_app(&replay, [936.0, 680.0]);
    let _ = take_writes(&writes);

    let before_out = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let before_comp = &app.panel_render_caches.conversation_composers[&panel_id];
    let before_height = before_comp.last_rendered_field_height();
    assert!(before_comp.draft.text.is_empty());
    assert!(before_comp.has_focus(&ctx));
    assert!(
        before_out
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Message the agent")),
        "focused empty composer must show placeholder before find"
    );

    // Open find bar, type query, step with Enter and Shift+Enter, close with Escape.
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    for ch in ["h", "a", "s", "h"] {
        let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text(ch.to_owned())]);
    }
    settle_find_worker(&ctx, &mut app, &mut clock);
    for _ in 0..6 {
        let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![key_press(Key::Enter, Modifiers::SHIFT)],
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![key_press(Key::Escape, Modifiers::NONE)],
    );
    let after_esc_out = step_frame(&ctx, &mut app, &mut clock, Vec::new());

    assert!(!app.panel_render_caches.conversation_finds[&panel_id].is_open());
    let esc_comp = &app.panel_render_caches.conversation_composers[&panel_id];
    assert_eq!(
        esc_comp.draft.text, "",
        "Enter/Shift+Enter/Escape must not write to composer draft"
    );
    assert_eq!(
        esc_comp.last_rendered_field_height(),
        before_height,
        "focused empty composer height must be unchanged after Escape"
    );
    assert!(
        after_esc_out
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Message the agent")),
        "focused empty composer must still show placeholder after Escape"
    );
    assert!(
        take_writes(&writes).is_empty(),
        "find field keys and Escape must write 0 bytes to the PTY"
    );

    // Re-open find bar, focus Close button, activate with Space (Key::Space + Event::Text(" ")).
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let close_id = FindBarIds::for_panel(panel_id.0).close;
    ctx.memory_mut(|m| m.request_focus(close_id));
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![key_press(Key::Space, Modifiers::NONE), Event::Text(" ".to_owned())],
    );
    let after_close_out = step_frame(&ctx, &mut app, &mut clock, Vec::new());

    assert!(!app.panel_render_caches.conversation_finds[&panel_id].is_open());
    let close_comp = &app.panel_render_caches.conversation_composers[&panel_id];
    assert_eq!(
        close_comp.draft.text, "",
        "Space on the find Close button must not leak a space into the composer draft"
    );
    assert_eq!(
        close_comp.last_rendered_field_height(),
        before_height,
        "composer height must be unchanged after closing find with Space"
    );
    assert!(
        after_close_out
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Message the agent")),
        "focused empty composer must still show placeholder after closing find with Space"
    );
    assert!(
        take_writes(&writes).is_empty(),
        "closing find with Space must write 0 bytes to the PTY"
    );
}
