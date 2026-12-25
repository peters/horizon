//! Search must fit above the draft, even when the draft fills a short panel.

use egui::{Event, Key, Modifiers};
use horizon_conversation::{AssetRef, ComposerAttachment, ComposerDraft};
use horizon_core::{ConversationTextSize, PanelId};

use super::{
    FIND_BAR_HEIGHT_NARROW, HorizonApp, key_press, linux_ctrl, multi_block_transcript, settle_find_worker,
    setup_find_app, step_frame, take_writes,
};

fn stage_draft(app: &mut HorizonApp, panel_id: PanelId, pictures: usize) -> ComposerDraft {
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer");
    composer.draft.text = "Map".to_owned();
    for index in 0..pictures {
        let name = format!("map-{index}.png");
        composer
            .draft
            .push_attachment(ComposerAttachment {
                asset: AssetRef::new(name.clone()),
                name,
                byte_size: 30,
                is_image: true,
                upload_percent: None,
            })
            .expect("picture");
    }
    composer.request_focus();
    composer.draft.clone()
}

fn check_small_panel(size: [f32; 2], text_size: ConversationTextSize, pictures: usize, why: bool) {
    let replay = multi_block_transcript();
    let (_temp, ctx, mut app, id, writes, mut clock) = setup_find_app(&replay, size);
    app.template_config.features.conversation_why_strip = why;
    app.board
        .panel_mut(id)
        .expect("panel")
        .set_conversation_text_size(text_size);
    let draft = stage_draft(&mut app, id, pictures);
    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    assert!(
        app.panel_render_caches.conversation_composers[&id]
            .last_drop_rect()
            .is_some()
    );
    let _ = take_writes(&writes);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    for _ in 0..2 {
        let search = &app.panel_render_caches.conversation_finds[&id];
        let bar = search.bar_rect().expect("search bar");
        assert!(
            (bar.height() - FIND_BAR_HEIGHT_NARROW).abs() <= 0.01,
            "{size:?} {pictures} pictures, {bar:?}"
        );
        assert!(bar.contains_rect(search.well_rect().expect("search well")));
        assert!(bar.contains_rect(search.close_rect().expect("close")));
        assert_eq!(search.chips_drawn_count(), 5);
        assert!(search.field_has_focus(&ctx, id));
        let composer = &app.panel_render_caches.conversation_composers[&id];
        if let Some(editor) = composer.last_drop_rect() {
            assert!(editor.top() >= bar.bottom());
            let close = ctx
                .read_response(super::FindBarIds::for_panel(id.0).close)
                .expect("close");
            let global_bar = ctx.layer_transform_to_global(close.layer_id).unwrap_or_default() * bar;
            assert!(composer.last_send_button_screen_rect().expect("send").top() >= global_bar.bottom());
        }
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("hash".to_owned())]);
    settle_find_worker(&ctx, &mut app, &mut clock);
    let search = &app.panel_render_caches.conversation_finds[&id];
    assert_eq!(search.query(), "hash");
    let first = search.current().expect("first match");
    for _ in 0..4 {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    assert!(
        app.panel_render_caches.conversation_finds[&id].last_painted_highlight_count() > 0,
        "missing highlight at {size:?} with {pictures} pictures"
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert_ne!(app.panel_render_caches.conversation_finds[&id].current(), Some(first));
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![key_press(Key::Enter, Modifiers::SHIFT)],
    );
    assert_eq!(app.panel_render_caches.conversation_finds[&id].current(), Some(first));
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![key_press(Key::Escape, Modifiers::NONE)],
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert!(!app.panel_render_caches.conversation_finds[&id].is_open());
    let composer = &app.panel_render_caches.conversation_composers[&id];
    assert!(composer.has_focus(&ctx));
    assert!(composer.last_drop_rect().is_some());
    assert_eq!(composer.draft, draft);
    assert_eq!(take_writes(&writes), b"");
}

#[test]
fn search_with_large_text_preserves_the_draft_and_pictures() {
    check_small_panel([320.0, 220.0], ConversationTextSize::from_percent(200), 1, false);
    check_small_panel([320.0, 220.0], ConversationTextSize::from_percent(200), 10, true);
}

#[test]
fn search_fits_after_the_picture_tray_wraps_to_two_rows() {
    check_small_panel([520.0, 340.0], ConversationTextSize::default(), 10, false);
    check_small_panel([520.0, 340.0], ConversationTextSize::default(), 1, false);
}

#[test]
fn search_fits_with_automatic_text_in_a_short_panel() {
    check_small_panel([320.0, 220.0], ConversationTextSize::default(), 0, true);
    check_small_panel([380.0, 260.0], ConversationTextSize::default(), 10, false);
    check_small_panel([320.0, 344.0], ConversationTextSize::default(), 10, false);
}

fn click_at(point: egui::Pos2) -> Vec<Event> {
    let press = |pressed| Event::PointerButton {
        pos: point,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    vec![Event::PointerMoved(point), press(true), press(false)]
}

#[test]
fn short_search_chips_receive_clicks_and_close_restores_the_field() {
    use super::{FindBarIds, FindScope, drawn_texts};

    let replay = multi_block_transcript();
    let (_temp, ctx, mut app, id, writes, mut clock) = setup_find_app(&replay, [320.0, 220.0]);
    app.template_config.features.conversation_why_strip = false;
    let draft = stage_draft(&mut app, id, 10);
    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    let old_send = app.panel_render_caches.conversation_composers[&id]
        .last_send_button_screen_rect()
        .expect("send")
        .center();
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("hash".to_owned())]);
    settle_find_worker(&ctx, &mut app, &mut clock);
    let submitted = app.panel_render_caches.conversation_finds[&id].worker_submits();
    for scope in [
        FindScope::Person,
        FindScope::Agent,
        FindScope::Code,
        FindScope::Tools,
        FindScope::All,
    ] {
        let output = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        let search = &app.panel_render_caches.conversation_finds[&id];
        let bar = search.bar_rect().expect("search bar");
        let chip = ctx
            .read_response(FindBarIds::for_panel(id.0).scope_id(scope))
            .expect("scope chip");
        let transform = ctx.layer_transform_to_global(chip.layer_id).unwrap_or_default();
        assert!(bar.contains_rect(chip.rect), "bar {bar:?} chip {:?}", chip.rect);
        assert!(
            chip.interact_rect.contains_rect(chip.rect),
            "partly hidden {scope:?} chip"
        );
        let target = transform * chip.rect;
        let labels = drawn_texts(&output);
        assert!(
            labels
                .iter()
                .any(|label| label.text == scope.label() && target.contains_rect(label.rect) && !label.cut),
            "complete label {scope:?} at {target:?} in {labels:?}"
        );
        let _ = step_frame(&ctx, &mut app, &mut clock, click_at(target.center()));
        let search = &app.panel_render_caches.conversation_finds[&id];
        assert_eq!(search.scope(), scope);
        assert_eq!(search.worker_submits(), submitted);
    }
    let _ = step_frame(&ctx, &mut app, &mut clock, click_at(old_send));
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("y".to_owned())]);
    assert!(
        app.panel_render_caches.conversation_composers[&id]
            .last_drop_rect()
            .is_none()
    );
    let native = egui::Id::unique(("native_image_paste_target", ctx.viewport_id()));
    assert_eq!(ctx.data(|data| data.get_temp::<(PanelId, egui::Id)>(native)), None);
    let close_button = ctx.read_response(FindBarIds::for_panel(id.0).close).expect("close");
    let close = ctx.layer_transform_to_global(close_button.layer_id).unwrap_or_default() * close_button.rect.center();
    let _ = step_frame(&ctx, &mut app, &mut clock, click_at(close));
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert!(!app.panel_render_caches.conversation_finds[&id].is_open());
    let composer = &app.panel_render_caches.conversation_composers[&id];
    assert!(composer.has_focus(&ctx));
    assert_eq!(composer.draft, draft);
    assert_eq!(take_writes(&writes), b"");
}

fn resize_while_reading(start: [f32; 2], position: f32) {
    let replay = multi_block_transcript();
    let (_temp, ctx, mut app, id, writes, mut clock) = setup_find_app(&replay, start);
    let draft = stage_draft(&mut app, id, 10);
    for _ in 0..4 {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    app.panel_render_caches
        .conversation_views
        .get_mut(&id)
        .expect("view")
        .set_scroll_offset_y(position);
    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    let before = app.panel_render_caches.conversation_views[&id].scroll_offset_y();
    assert!(before > 0.0);
    let initial = app.board.panel(id).expect("panel").conversation_reading_position();
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    for size in [[320.0, 220.0], [520.0, 340.0], [700.0, 480.0], start] {
        app.board.panel_mut(id).expect("panel").layout.size = size;
        for _ in 0..3 {
            let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        }
        let search = &app.panel_render_caches.conversation_finds[&id];
        assert!(search.field_has_focus(&ctx, id));
        assert_eq!(search.chips_drawn_count(), 5);
        assert_eq!(app.panel_render_caches.conversation_composers[&id].draft, draft);
    }
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![key_press(Key::Escape, Modifiers::NONE)],
    );
    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    let view = &app.panel_render_caches.conversation_views[&id];
    assert!(!view.is_following_tail());
    assert!((view.scroll_offset_y() - before).abs() <= 1.0);
    assert_eq!(
        app.board.panel(id).expect("panel").conversation_reading_position(),
        initial
    );
    assert_eq!(take_writes(&writes), b"");
}

#[test]
fn opening_and_closing_a_short_search_preserves_the_reading_position() {
    // At this offset the short viewport can fall entirely inside a gap between messages.
    resize_while_reading([380.0, 260.0], 311.0);
    resize_while_reading([380.0, 380.0], 311.0);
    resize_while_reading([520.0, 340.0], 450.0);
}

const PERMISSION: &str = concat!(
    "\x1b[?2004h",
    "❯ Check the timetable.\r\n\r\n",
    "● Checking.\r\n\r\n",
    "────────────────────────────────────────────────────\r\n",
    " Bash command\r\n\r\n",
    "  echo Harbor\r\n",
    "\x1b[2m  Print the destination\x1b[0m\r\n\r\n",
    " Do you want to proceed?\r\n",
    "❯ 1. Yes\r\n",
    "  2. Yes, and don't ask again\r\n",
    "  3. No\r\n\r\n",
    "Esc to cancel\r\n",
);

fn check_card(replay: &[u8], choice: &str) {
    use super::{FindBarIds, drawn_texts};

    let (_temp, ctx, mut app, id, writes, mut clock) = setup_find_app(replay, [320.0, 220.0]);
    app.template_config.features.conversation_why_strip = false;
    for _ in 0..4 {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    let ids = FindBarIds::for_panel(id.0);
    let search = &app.panel_render_caches.conversation_finds[&id];
    assert!(!search.is_open());
    let keys = || {
        vec![
            key_press(Key::Num1, Modifiers::NONE),
            Event::Text("1".to_owned()),
            key_press(Key::Enter, Modifiers::NONE),
        ]
    };
    for opening in [true, false] {
        let mut events = keys();
        if opening {
            events.insert(0, key_press(Key::F, linux_ctrl()));
        } else {
            app.board.panel_mut(id).expect("panel").layout.size = [320.0, 220.0];
        }
        let output = step_frame(&ctx, &mut app, &mut clock, events);
        let labels = drawn_texts(&output);
        assert!(labels.iter().any(|label| label.text.contains(choice)), "{labels:?}");
        assert!(!app.panel_render_caches.conversation_finds[&id].is_open());
        assert!(!ids.any_has_focus(&ctx));
        assert_eq!(take_writes(&writes), b"");
        assert!(app.panel_render_caches.conversation_composers[&id].draft.is_empty());
        app.board.panel_mut(id).expect("panel").layout.size = [760.0, 620.0];
        for _ in 0..3 {
            let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        }
        let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        let search = &app.panel_render_caches.conversation_finds[&id];
        assert!(search.field_has_focus(&ctx, id));
        assert_eq!(search.chips_drawn_count(), 5);
        assert_eq!(take_writes(&writes), b"");
    }
}

#[test]
fn short_permission_keeps_its_choices_and_releases_search_focus() {
    check_card(PERMISSION.as_bytes(), "Yes");
}

#[test]
fn short_question_keeps_its_choices_and_releases_search_focus() {
    let question = include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/q4-two-questions.txt")
        .replace('\n', "\r\n");
    check_card(question.as_bytes(), "SQLite");
}

#[test]
fn closing_search_after_a_background_click_keeps_the_draft() {
    let replay = multi_block_transcript();
    let (_temp, ctx, mut app, id, writes, mut clock) = setup_find_app(&replay, [320.0, 220.0]);
    app.template_config.features.conversation_why_strip = false;
    let draft = stage_draft(&mut app, id, 1);
    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    let old_send = app.panel_render_caches.conversation_composers[&id]
        .last_send_button_screen_rect()
        .expect("send");
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, click_at(old_send.center()));
    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![
            key_press(Key::Escape, Modifiers::NONE),
            key_press(Key::Enter, Modifiers::NONE),
            Event::Text("x".into()),
        ],
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let composer = &app.panel_render_caches.conversation_composers[&id];
    assert!(composer.has_focus(&ctx));
    assert_eq!(composer.draft, draft);
    assert_eq!(take_writes(&writes), b"");
}

#[test]
fn panel_below_the_search_height_has_no_hidden_field() {
    let replay = multi_block_transcript();
    let (_temp, ctx, mut app, id, writes, mut clock) = setup_find_app(&replay, [320.0, 220.0]);
    app.template_config.features.conversation_why_strip = false;
    let draft = stage_draft(&mut app, id, 1);
    let ids = super::FindBarIds::for_panel(id.0);
    for (width, height, why) in [
        (320.0, 168.0, false),
        (760.0, 132.0, false),
        (320.0, 186.0, true),
        (760.0, 150.0, true),
    ] {
        app.template_config.features.conversation_why_strip = why;
        for delta in [-1.0, 0.0] {
            app.board.panel_mut(id).expect("panel").layout.size = [width, height + delta];
            for _ in 0..3 {
                let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
            }
            let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
            let state = &app.panel_render_caches.conversation_finds[&id];
            if delta < 0.0 {
                assert!(!state.is_open());
                assert!(!ids.any_has_focus(&ctx));
                assert!(
                    app.panel_render_caches.conversation_composers[&id]
                        .last_drop_rect()
                        .is_some()
                );
            } else {
                assert!(state.is_open());
                assert!(ids.any_has_focus(&ctx));
                let _ = step_frame(
                    &ctx,
                    &mut app,
                    &mut clock,
                    vec![key_press(Key::Escape, Modifiers::NONE)],
                );
            }
            assert_eq!(take_writes(&writes), b"");
            assert_eq!(app.panel_render_caches.conversation_composers[&id].draft, draft);
        }
    }
}
