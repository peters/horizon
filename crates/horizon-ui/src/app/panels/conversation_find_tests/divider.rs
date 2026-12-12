//! Find counts, highlights and visits the displayed divider labels (CONV-118).

use std::collections::HashMap;

use egui::{Event, Key, Modifiers, Pos2, Rect, Vec2};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};
use horizon_core::{FindQuery, FindRole, PanelKind, count_matches};

use super::super::conversation_find::compute_counter_text_for_test;
use super::{
    FindApp, drawn_texts, key_press, linux_ctrl, settle_find_worker, setup_find_app_for_kind, step_frame, take_writes,
};

use crate::app::bootstrap::configure_fonts;
use crate::conversation_view::find::{FindGalleyCache, FindMatchTarget, FindPaint, FindScope, Occurrence};
use crate::conversation_view::find_bar::FindCounterText;
use crate::conversation_view::find_tool_badge::ToolBadgeCache;
use crate::conversation_view::{ConversationView, ConversationViewOptions, PlaceholderEmbedPainter};

const DIVIDER_BLOCK: BlockId = BlockId::new(2);

fn document() -> ConversationDocument {
    let reply = |id: u64, text: &str| Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
            text: text.to_owned(),
            style: InlineStyle::NONE,
            link: None,
        }])]),
    };
    ConversationDocument {
        has_conversation_form: true,
        revision: 1,
        blocks: vec![
            reply(1, "The first reply."),
            Block {
                id: DIVIDER_BLOCK,
                body: BlockBody::Divider("Conversation interrupted".to_owned()),
            },
            reply(3, "The second reply."),
        ],
        status: None,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    }
}

#[derive(Default)]
struct DividerPaint {
    count: Option<u16>,
    target: Option<Rect>,
    clip: Option<Rect>,
}

fn frame(scope: FindScope, clip: Rect) -> DividerPaint {
    let ctx = egui::Context::default();
    ctx.set_fonts(configure_fonts());
    let mut view = ConversationView::new(4);
    let doc = document();
    let query = FindQuery::new("interrupted", false).expect("valid query");
    let mut galley_cache = FindGalleyCache::default();
    let mut painted_counts = HashMap::new();
    let mut tool_badges = ToolBadgeCache::default();
    let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 500.0));
    let mut paint = DividerPaint::default();
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.scope_builder(egui::UiBuilder::new().max_rect(viewport), |ui| {
            ui.shrink_clip_rect(clip);
            let mut find = FindPaint::new(
                &query,
                scope,
                1,
                Some(FindMatchTarget {
                    block_id: DIVIDER_BLOCK,
                    occurrence: Occurrence::Index(0),
                }),
                true,
                &mut galley_cache,
                &mut painted_counts,
                &mut tool_badges,
                None,
                viewport,
                14.0,
            );
            let _ = view.show_with_embeds_and_find(
                ui,
                &doc,
                ConversationViewOptions::default(),
                &mut PlaceholderEmbedPainter,
                Some(&mut find),
                None,
            );
            paint.target = find.current_match_rect;
            paint.clip = find.current_match_clip_rect;
        });
    });
    out.textures_delta.clear();
    paint.count = painted_counts.get(&DIVIDER_BLOCK).copied();
    paint
}

#[test]
fn find_paints_the_match_in_a_divider_label() {
    let doc = document();
    let query = FindQuery::new("interrupted", false).expect("valid query");
    let counts = count_matches(&doc, &query, true);
    assert_eq!(counts.by_role[FindRole::Agent.index()], 1);
    assert_eq!(counts.blocks.len(), 1);
    assert_eq!(counts.blocks[0].block_id, DIVIDER_BLOCK);

    let paint = frame(FindScope::All, Rect::EVERYTHING);
    assert_eq!(paint.count, Some(1));
    let target = paint.target.expect("current match");
    assert!(target.is_positive());
    assert!(paint.clip.expect("label clip").contains_rect(target));
}

#[test]
fn clipped_divider_keeps_its_count_and_navigation_target() {
    let clip = Rect::from_min_size(Pos2::ZERO, Vec2::splat(1.0));
    let paint = frame(FindScope::All, clip);
    assert_eq!(paint.count, Some(1));
    let target = paint.target.expect("target for automatic scroll");
    assert!(target.is_positive());
    assert!(!paint.clip.expect("label clip").intersects(target));
}

#[test]
fn divider_label_follows_the_scope_of_the_agent() {
    let paint = frame(FindScope::Agent, Rect::EVERYTHING);
    assert_eq!(paint.count, Some(1));
    assert!(paint.target.is_some());

    for scope in [FindScope::Person, FindScope::Code, FindScope::Tools] {
        let paint = frame(scope, Rect::EVERYTHING);
        assert_eq!(paint.count, Some(0), "{scope:?}");
        assert_eq!(paint.target, None, "{scope:?}");
    }
}

fn open_find(fixture: &str, width: f32) -> FindApp {
    let replay = fixture.replace("\\x1b", "\x1b").replace('\n', "\r\n");
    let (temp, ctx, mut app, panel_id, writes, mut clock) =
        setup_find_app_for_kind(PanelKind::Codex, replay.as_bytes(), [width, 720.0]);
    // The initial board can place the bottom half of the panel outside the window.
    app.canvas_view.pan_offset[1] += 100.0 - app.panel_screen_rects[&panel_id].top();
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert!(app.panel_screen_rects[&panel_id].bottom() <= super::VIEWPORT[1]);
    (temp, ctx, app, panel_id, writes, clock)
}

#[test]
fn find_navigates_between_dividers_and_skips_hidden_notice_text() {
    let fixture = include_str!("../../../../../../scripts/conversation-smoke/fixtures/codex-dividers.txt");
    let (_temp, ctx, mut app, panel_id, writes, mut clock) = open_find(fixture, 936.0);
    let doc = app
        .board
        .panel(panel_id)
        .expect("panel")
        .conversation()
        .current()
        .expect("document");
    let dividers: Vec<_> = doc
        .blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Divider(label) => Some((block.id, label.as_str())),
            _ => None,
        })
        .collect();
    let &[(first, "Conversation interrupted"), (second, "Conversation compacted")] = dividers.as_slice() else {
        panic!("expected both divider labels, got {dividers:?}");
    };

    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("Conversation".into())]);
    assert_eq!(
        app.panel_render_caches.conversation_finds[&panel_id].last_painted_highlight_count(),
        2
    );
    settle_find_worker(&ctx, &mut app, &mut clock);

    for (key, expected, current) in [
        (None, first, 1),
        (Some(Modifiers::NONE), second, 2),
        (Some(Modifiers::SHIFT), first, 1),
    ] {
        if let Some(modifiers) = key {
            let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, modifiers)]);
        }
        let state = &app.panel_render_caches.conversation_finds[&panel_id];
        assert_eq!(state.current().map(|target| target.block_id), Some(expected));
        assert_eq!(state.painted_count(expected), Some(1));
        assert_eq!(
            compute_counter_text_for_test(state),
            FindCounterText::Position { current, total: 2 }
        );
    }

    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("differently".into())]);
    settle_find_worker(&ctx, &mut app, &mut clock);
    let state = &app.panel_render_caches.conversation_finds[&panel_id];
    assert_eq!(state.query(), "differently");
    assert_eq!(compute_counter_text_for_test(state), FindCounterText::NoMatches);
    assert_eq!(state.last_painted_highlight_count(), 0);
    assert_eq!(take_writes(&writes), Vec::<u8>::new());
}

#[test]
fn wrapped_divider_match_stays_between_replies_after_resize() {
    let fixture = include_str!("../../../../../../scripts/conversation-smoke/fixtures/codex-review-divider.txt");
    let (_temp, ctx, mut app, panel_id, _writes, mut clock) = open_find(fixture, 460.0);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("marina".into())]);
    settle_find_worker(&ctx, &mut app, &mut clock);

    let mut label_height = f32::INFINITY;
    for width in [460.0, 936.0] {
        app.board.panel_mut(panel_id).expect("panel").layout.size[0] = width;
        let output = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        let texts = drawn_texts(&output);
        let rect = |prefix: &str| {
            let text = texts
                .iter()
                .find(|t| t.text.starts_with(prefix))
                .unwrap_or_else(|| panic!("no text for {prefix}"));
            assert!(!text.cut, "truncated text for {prefix}");
            text.rect
        };
        let label = rect("Code review started");
        let above = rect("I found five");
        let below = rect("All five");
        assert!(
            above.bottom() <= label.top() && label.bottom() <= below.top(),
            "the divider must fit between replies at {width} pt: {above:?} {label:?} {below:?}"
        );
        assert!(label.height() < label_height, "the wider label must take fewer rows");
        label_height = label.height();
        let state = &app.panel_render_caches.conversation_finds[&panel_id];
        assert_eq!(state.last_painted_highlight_count(), 1);
        assert_eq!(
            compute_counter_text_for_test(state),
            FindCounterText::Position { current: 1, total: 1 }
        );
    }
}
