//! A mirrored question and its separate Reply row must share the panel
//! even when the heading grows on a zoomed-out canvas.

use egui::{Context, Event, FullOutput, Key, Modifiers, PointerButton, Pos2, Rect, Shape};
use horizon_core::sync::{SyncDeviceRole, SyncPanelKind};
use horizon_core::{ConversationTextSize, PanelId, PanelView};

use super::{HorizonApp, raw_input, single_reply_fixture};
use crate::app::panels::brief_chrome::prompt_reply_id;
use crate::test_egui::DiscardTextures;

const QUESTION: &str = "Which storage backend should we use for the local mirror cache?";
const SMALL: [f32; 2] = [320.0, 220.0];
const LARGE: [f32; 2] = [840.0, 600.0];

fn replay() -> String {
    let source = include_str!("../../../../../../../horizon-conversation/tests/fixtures/terminal/q4-two-questions.txt");
    let plan =
        "● [lane tide] working | title: Harbor schedule | plan: map; check; mark; print; send; audit; close | 1 done";
    source
        .replace(
            "● I have two short questions before generating the configuration.",
            plan,
        )
        .replace('\n', "\r\n")
}

fn frame(ctx: &Context, app: &mut HorizonApp, events: Vec<Event>) -> FullOutput {
    let mut raw = raw_input([2360.0, 1600.0], None);
    raw.events = events;
    ctx.run_ui(raw, |ui| {
        let keys = ui.input(|i| i.events.clone());
        app.terminal_keyboard_events = app.terminal_events_for_viewport(ui.ctx(), &keys);
        app.render_panels(ui.ctx());
    })
    .discard_textures()
}

fn scene(ctx: &Context, app: &mut HorizonApp) -> FullOutput {
    for _ in 0..6 {
        let _ = frame(ctx, app, Vec::new());
    }
    frame(ctx, app, Vec::new())
}

fn click(ctx: &Context, app: &mut HorizonApp, pos: Pos2) {
    let _ = frame(ctx, app, vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        let button = Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let _ = frame(ctx, app, vec![Event::PointerMoved(pos), button]);
    }
}

fn visible_line(output: &FullOutput, text: &str) -> Option<Rect> {
    fn line(shape: &Shape, clip: Rect, needle: &str) -> Option<Rect> {
        match shape {
            Shape::Text(label) if label.galley.text() == needle => {
                let row = label.galley.rows.first()?;
                let rect = Rect::from_min_size(label.pos + row.pos.to_vec2(), row.size);
                (rect.is_positive() && clip.expand(0.5).contains_rect(rect)).then_some(rect)
            }
            Shape::Vec(shapes) => shapes.iter().find_map(|s| line(s, clip, needle)),
            _ => None,
        }
    }
    output.shapes.iter().find_map(|s| line(&s.shape, s.clip_rect, text))
}

fn check_drafts(app: &mut HorizonApp, id: PanelId) {
    assert_eq!(
        app.panel_render_caches.conversation_composers[&id].draft.text,
        "garden-composer"
    );
    assert_eq!(app.sync.prompt_reply_draft_mut(id).as_str(), "garden-reply");
    assert_eq!(app.sync.test_input_record_count(), 0);
}

fn reply_measurements(ctx: &Context, id: PanelId, output: &FullOutput) -> [f32; 4] {
    let reply = visible_line(output, "garden-reply").expect("visible draft");
    let send = visible_line(output, "Send").expect("visible Send");
    let badge = visible_line(output, "View & approve").expect("role label");
    assert!(badge.bottom() <= reply.top() && badge.bottom() <= send.top() && reply.right() < send.left());
    let field = ctx.read_response(prompt_reply_id(id)).expect("reply input");
    let hit = ctx.layer_transform_to_global(field.layer_id).unwrap_or_default() * field.interact_rect;
    assert!(
        hit.expand(0.5).contains_rect(reply) && !hit.intersects(send),
        "{hit:?} vs {reply:?} {send:?}"
    );
    [reply.height(), send.height(), badge.height(), hit.height()]
}

fn check_role(role: SyncDeviceRole) {
    let ctx = Context::default();
    let (_tmp, _home, _term, mut app, id, _summary) =
        single_reply_fixture(&ctx, SyncPanelKind::Claude, replay().as_bytes(), role);
    app.template_config.features.zoom_text_boost = true;
    for show_why in [false, true] {
        app.template_config.features.conversation_why_strip = show_why;
        for text in [ConversationTextSize::default(), ConversationTextSize::from_percent(200)] {
            app.board
                .panel_mut(id)
                .expect("mirror")
                .set_conversation_text_size(text);
            for zoom in [0.5, 0.57, 0.8, 1.0, 1.5, 2.0, 0.5] {
                app.canvas_view.zoom = zoom;
                let mut reference = None;
                for size in [LARGE, SMALL, [320.0, 255.0], [320.0, 291.0]] {
                    app.board.panel_mut(id).expect("mirror").layout.size = size;
                    let output = scene(&ctx, &mut app);
                    assert!(
                        visible_line(&output, QUESTION).is_some(),
                        "{role:?} {show_why} {text:?} {size:?} {zoom}"
                    );
                    if size[1] > 500.0 {
                        assert_eq!(visible_line(&output, "WHY").is_some(), show_why);
                    }
                    if role == SyncDeviceRole::ViewAndApprove {
                        let current = reply_measurements(&ctx, id, &output);
                        let large = reference.get_or_insert(current);
                        for (actual, expected) in current.into_iter().zip(*large) {
                            assert!((actual - expected).abs() < 0.6, "{current:?} vs {large:?}");
                        }
                    } else {
                        assert!(visible_line(&output, "garden-reply").is_none());
                    }
                    check_drafts(&mut app, id);
                }
            }
        }
    }
}

#[test]
fn mirrored_question_with_full_control_keeps_its_title_during_zoom() {
    check_role(SyncDeviceRole::Full);
}

#[test]
fn mirrored_question_with_reply_keeps_its_title_during_zoom() {
    check_role(SyncDeviceRole::ViewAndApprove);
}

#[test]
fn compact_reply_keeps_its_hit_target_and_both_drafts_across_a_why_sheet() {
    let ctx = Context::default();
    let (_tmp, _home, _term, mut app, id, _summary) = single_reply_fixture(
        &ctx,
        SyncPanelKind::Claude,
        replay().as_bytes(),
        SyncDeviceRole::ViewAndApprove,
    );
    app.template_config.features.zoom_text_boost = true;
    app.template_config.features.conversation_why_strip = true;
    app.canvas_view.zoom = 0.5;
    app.board
        .panel_mut(id)
        .expect("mirror")
        .set_conversation_text_size(ConversationTextSize::from_percent(200));
    let _ = scene(&ctx, &mut app);
    let strip = app.panel_render_caches.conversation_views[&id]
        .why_strip()
        .last_strip_screen_rect()
        .expect("Why");
    click(&ctx, &mut app, strip.center());
    app.board.panel_mut(id).expect("mirror").layout.size = SMALL;
    let _ = scene(&ctx, &mut app);
    let why = app.panel_render_caches.conversation_views[&id].why_strip();
    assert!(why.is_open() && why.last_plan_sheet().step_rows.len() >= 7);
    for pressed in [true, false] {
        let esc = Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let _ = frame(&ctx, &mut app, vec![esc]);
    }
    let output = scene(&ctx, &mut app);
    assert!(!app.panel_render_caches.conversation_views[&id].why_strip().is_open());
    assert!(visible_line(&output, QUESTION).is_some());
    let draft = visible_line(&output, "garden-reply").expect("draft");
    click(&ctx, &mut app, draft.center());
    assert!(ctx.memory(|m| m.has_focus(prompt_reply_id(id))));
    check_drafts(&mut app, id);
}

#[test]
fn chrome_boost_is_unchanged_in_terminal_and_when_disabled() {
    let ctx = Context::default();
    let (_tmp, _home, _term, mut app, id, _summary) = single_reply_fixture(
        &ctx,
        SyncPanelKind::Claude,
        replay().as_bytes(),
        SyncDeviceRole::ViewAndApprove,
    );
    app.canvas_view.zoom = 0.5;
    app.board.panel_mut(id).expect("mirror").layout.size = SMALL;
    for (view, enabled) in [(PanelView::Terminal, true), (PanelView::Conversation, false)] {
        app.template_config.features.zoom_text_boost = enabled;
        app.board.panel_mut(id).expect("mirror").set_view(view);
        let _ = scene(&ctx, &mut app);
        let panel = app.board.panel(id).expect("mirror");
        let geometry = app
            .panel_screen_geometry(panel, app.canvas_rect(&ctx))
            .expect("visible panel");
        assert!((geometry.chrome_boost - app.panel_chrome_boost()).abs() < f32::EPSILON);
        check_drafts(&mut app, id);
    }
}

#[test]
fn chrome_boost_returns_as_a_mirrored_question_gains_height() {
    let ctx = Context::default();
    let (_tmp, _home, _term, mut app, id, _summary) = single_reply_fixture(
        &ctx,
        SyncPanelKind::Claude,
        replay().as_bytes(),
        SyncDeviceRole::ViewAndApprove,
    );
    app.canvas_view.zoom = 0.5;
    app.template_config.features.zoom_text_boost = true;
    for (height, expected_bars) in [(220.0, 142.0), (255.0, 177.0), (291.0, 213.0), (340.0, 213.0)] {
        app.board.panel_mut(id).expect("mirror").layout.size = [320.0, height];
        let _ = scene(&ctx, &mut app);
        let panel = app.board.panel(id).expect("mirror");
        let geometry = app
            .panel_screen_geometry(panel, app.canvas_rect(&ctx))
            .expect("visible panel");
        let bars = horizon_core::PanelChromeHeights::new(
            true,
            geometry.insets.goal_height,
            geometry.insets.prompt_bar_height,
            geometry.chrome_boost,
        );
        assert!(
            (bars.head + bars.goal + bars.prompt_bar - expected_bars).abs() < 0.01,
            "{height} {bars:?}"
        );
        check_drafts(&mut app, id);
    }
}
