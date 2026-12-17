use std::time::Instant;

use egui::{Event, Key, Modifiers};
use horizon_conversation::{AssetRef, ComposerAction, ComposerAttachment, ComposerError, PROMPT_SUBMIT_ENTER_DELAY};
use horizon_core::{PanelAgentState, PanelKind, PanelView};

use super::{
    IDLE_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag, click_at, find_text_rect, frame, key_press,
    key_release, stop_recovery::TestClock, take_writes, wait_for_doc,
};

/// Complete each independent trial before the test starts another send.
pub(super) fn finish_single_submit(ctx: &egui::Context, app: &mut super::HorizonApp, writes: &super::CapturedWrites) {
    assert_eq!(take_writes(writes).len(), 1);
    app.poll_delayed_composer_writes_at(ctx, Instant::now() + PROMPT_SUBMIT_ENTER_DELAY);
    assert_eq!(take_writes(writes), [b"\r".to_vec()]);
}

#[test]
fn work_after_paste_cancels_the_final_enter_and_keeps_the_current_draft() {
    use super::stop_recovery::{empty_claude_screen, feed_screen, working_claude_screen};
    use super::wait_for_conversation;

    for next in [false, true] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let mut clock = TestClock::new(&ctx);
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            empty_claude_screen(),
            [40.0, 40.0],
            [440.0, 460.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, id);
        let draft_message = |app: &mut super::HorizonApp, name: &str| {
            let _ = frame(&ctx, app, vec![Event::Text(name.into())]);
            let draft = &mut app
                .panel_render_caches
                .conversation_composers
                .get_mut(&id)
                .expect("composer")
                .draft;
            assert_eq!(draft.text, name);
            draft
                .push_attachment(ComposerAttachment {
                    asset: AssetRef::new(format!("{name}.png")),
                    name: format!("{name}.png"),
                    byte_size: 30,
                    is_image: true,
                    upload_percent: None,
                })
                .expect("attachment");
            draft.clone()
        };
        let original = draft_message(&mut app, "North");
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let _ = frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
        assert_eq!(take_writes(&writes), [b"\x1b[200~North.png North\x1b[201~".to_vec()]);
        let pending = frame(&ctx, &mut app, Vec::new());
        assert!(find_text_rect(&pending, "Sending · 1 file · North").is_some());
        assert!(find_text_rect(&pending, "North.png").is_none());
        let expected = if next {
            draft_message(&mut app, "East")
        } else {
            original
        };

        feed_screen(&app, id, working_claude_screen());
        let _ = wait_for_conversation(&ctx, &mut app, id, "working", |conv| {
            conv.current().is_some_and(|doc| {
                doc.status
                    .as_ref()
                    .is_some_and(horizon_conversation::StatusLine::is_active_work)
            })
        });
        assert!(app.delayed_composer_writes.has_pending_for_panel(id));
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
        let output = frame(&ctx, &mut app, Vec::new());
        assert!(!app.delayed_composer_writes.has_pending_for_panel(id));
        assert!(find_text_rect(&output, "Sending ·").is_none());
        let composer = &app.panel_render_caches.conversation_composers[&id];
        assert_eq!(composer.draft, expected);
        assert_eq!(take_writes(&writes), [] as [Vec<u8>; 0]);
        assert!(
            find_text_rect(&output, "Final Enter canceled. Check Terminal before retrying.").is_some(),
            "expected the canceled Enter notice, got {:?}",
            composer.submit_error()
        );

        feed_screen(&app, id, empty_claude_screen());
        let _ = wait_for_conversation(&ctx, &mut app, id, "idle", |conv| {
            conv.current().is_some_and(|doc| doc.status.is_none())
        });
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
        let composer = &app.panel_render_caches.conversation_composers[&id];
        assert!(composer.submit_error().is_none());
        assert_eq!(composer.draft, expected);
        assert_eq!(take_writes(&writes), [] as [Vec<u8>; 0]);
    }
}

#[test]
fn two_equal_submissions_before_enter_keep_the_second_draft_through_a_view_change() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let mut clock = TestClock::new(&ctx);
    let (id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [900.0, 640.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, id);
    let paste = b"\x1b[200~Check tide\x1b[201~".to_vec();

    for _ in 0..2 {
        let _ = frame(&ctx, &mut app, vec![Event::Text("Check tide".into())]);
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let _ = frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
    }
    assert_eq!(take_writes(&writes), std::slice::from_ref(&paste));
    let pending = frame(&ctx, &mut app, Vec::new());
    assert!(find_text_rect(&pending, "Sending · Check tide").is_some());
    assert_eq!(
        app.panel_render_caches.conversation_composers[&id].draft.text,
        "Check tide"
    );

    for (label, view) in [
        ("Terminal", PanelView::Terminal),
        ("Conversation", PanelView::Conversation),
    ] {
        let output = frame(&ctx, &mut app, Vec::new());
        let tab = find_text_rect(&output, label).expect("view tab");
        let _ = click_at(&ctx, &mut app, tab.center());
        assert_eq!(app.board.panel(id).expect("panel").effective_view(true), view);
        assert_eq!(take_writes(&writes), [] as [Vec<u8>; 0]);
    }
    app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
    assert_eq!(take_writes(&writes), [b"\r".to_vec()]);
    assert!(app.delayed_composer_writes.is_empty());
    assert_eq!(
        app.panel_render_caches.conversation_composers[&id].draft.text,
        "Check tide"
    );

    // A second explicit send of the same text is a separate message.
    let output = frame(&ctx, &mut app, Vec::new());
    assert!(find_text_rect(&output, "Sending ·").is_none());
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
    assert_eq!(take_writes(&writes), [paste, b"\r".to_vec()]);
    assert!(app.panel_render_caches.conversation_composers[&id].draft.is_empty());
}

#[test]
fn send_button_keeps_the_next_message_and_image_out_of_the_previous_paste() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    app.root_viewport_stabilizer = None;
    let mut clock = TestClock::new(&ctx);
    let (id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [900.0, 640.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, id);
    let _ = frame(&ctx, &mut app, vec![Event::Text("North".into())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
    let _ = frame(&ctx, &mut app, vec![Event::Text("East".into())]);
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get_mut(&id)
        .expect("composer");
    composer
        .draft
        .push_attachment(ComposerAttachment {
            asset: AssetRef::new("route.png"),
            name: "route.png".into(),
            byte_size: 30,
            is_image: true,
            upload_percent: None,
        })
        .expect("attachment");
    let draft = composer.draft.clone();
    let expected = draft.validate_submit().expect("valid draft").initial;
    for _ in 0..3 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    let send = app.panel_render_caches.conversation_composers[&id]
        .last_send_button_screen_rect()
        .expect("Send");
    let _ = frame(&ctx, &mut app, vec![Event::PointerMoved(send.center())]);
    let _ = click_at(&ctx, &mut app, send.center());
    let output = frame(&ctx, &mut app, Vec::new());
    let composer = &app.panel_render_caches.conversation_composers[&id];
    assert_eq!(composer.draft, draft);
    assert_eq!(composer.history.len(), 1);
    assert_eq!(
        composer.submit_error(),
        Some(ComposerError::SubmitInProgress.to_string().as_str()),
        "Send at {send:?}"
    );
    assert!(find_text_rect(&output, "Draft kept").is_some());
    assert!(find_text_rect(&output, "Sending · North").is_some());
    assert!(find_text_rect(&output, "Sending · East").is_none());
    app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
    assert_eq!(
        take_writes(&writes),
        [b"\x1b[200~North\x1b[201~".to_vec(), b"\r".to_vec()]
    );
    assert!(app.delayed_composer_writes.is_empty());

    let _ = frame(&ctx, &mut app, Vec::new());
    let send = app.panel_render_caches.conversation_composers[&id]
        .last_send_button_screen_rect()
        .expect("Send");
    let _ = frame(&ctx, &mut app, vec![Event::PointerMoved(send.center())]);
    let _ = click_at(&ctx, &mut app, send.center());
    app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
    assert_eq!(take_writes(&writes), [expected, b"\r".to_vec()]);
    let composer = &app.panel_render_caches.conversation_composers[&id];
    assert!(composer.draft.is_empty());
    assert_eq!(composer.history.len(), 2);
    assert!(composer.submit_error().is_none());
}

#[test]
fn sync_composer_waits_for_its_own_home_through_enter_and_a_held_click() {
    let mut pair = super::background_shell::synced_away_claude_panel();
    let (ctx, app, id) = (&pair.away_ctx, &mut pair.away_app, pair.away_panel_id);
    app.board.focus(id);
    let _ = frame(ctx, app, Vec::new());
    let _ = frame(ctx, app, vec![Event::Text("East".into())]);
    let (node, _) = app.sync.remote_panel_key(id).expect("mirror");
    let sub = app.sync.subscriber().expect("connected");
    let before = app.sync.test_input_record_count();
    let live = sub.board_summary().expect("summary");
    let mut offline = live.clone();
    let home = offline.nodes.iter_mut().find(|n| n.node_id == node).expect("target");
    let mut other = home.clone();
    other.node_id = "another-home".into();
    home.online = false;
    offline.nodes.push(other);
    app.sync.set_cached_summary_for_test(offline);
    assert!(app.sync.home_node_reachable("another-home"));
    assert!(!app.sync.home_node_reachable(&node));

    // Draw without pulling a new summary from the live subscriber.
    let draw = |app: &mut super::HorizonApp, events| {
        let mut input = super::raw_input(super::VIEWPORT, None);
        input.events = events;
        let mut out = ctx.run_ui(input, |ui| {
            let events = ui.input(|i| i.events.clone());
            app.terminal_keyboard_events = app.terminal_events_for_viewport(ui.ctx(), &events);
            app.render_panels(ui.ctx());
        });
        out.textures_delta.clear();
        out
    };
    let out = draw(app, Vec::new());
    assert!(find_text_rect(&out, "Offline · Not queued").is_some());
    assert!(find_text_rect(&out, "Enter sends").is_none());
    let _ = draw(app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = draw(app, vec![key_release(Key::Enter, Modifiers::NONE)]);
    let composer = &app.panel_render_caches.conversation_composers[&id];
    assert!(composer.submit_error().is_some_and(|s| s.contains("not queued")));
    assert_eq!(composer.draft.text, "East");
    assert_eq!(composer.history.len(), 0);

    let pos = composer.last_send_button_screen_rect().expect("Send").center();
    let press = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let _ = draw(app, vec![Event::PointerMoved(pos)]);
    let _ = draw(app, vec![press(true)]);
    app.sync.set_cached_summary_for_test(live);
    assert!(app.sync.home_node_reachable(&node));
    let _ = draw(app, Vec::new());
    let _ = draw(app, vec![press(false)]);
    assert_eq!(app.sync.test_input_record_count(), before);
    assert!(!app.delayed_composer_writes.has_pending_for_panel(id));
    assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, "East");

    // Only a new click on the same button can submit the saved text.
    let _ = draw(app, vec![press(true)]);
    let _ = draw(app, vec![press(false)]);
    assert!(app.delayed_composer_writes.has_pending_for_panel(id));
    app.poll_delayed_composer_writes_at(ctx, pair.t0 + PROMPT_SUBMIT_ENTER_DELAY);
    assert_eq!(app.sync.test_input_record_count(), before + 2);
    assert_eq!(app.panel_render_caches.conversation_composers[&id].history.len(), 1);
    assert!(app.panel_render_caches.conversation_composers[&id].draft.is_empty());
}

#[test]
fn mirrored_panel_keeps_the_second_draft_until_an_explicit_retry() {
    let mut pair = super::background_shell::synced_away_claude_panel();
    let (ctx, app, id) = (&pair.away_ctx, &mut pair.away_app, pair.away_panel_id);
    app.board.focus(id);
    let _ = frame(ctx, app, Vec::new());
    for text in ["North", "East"] {
        let _ = frame(ctx, app, vec![Event::Text(text.into())]);
        let _ = frame(ctx, app, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let _ = frame(ctx, app, vec![key_release(Key::Enter, Modifiers::NONE)]);
    }
    assert!(app.delayed_composer_writes.has_pending_for_panel(id));
    app.poll_delayed_composer_writes_at(ctx, pair.t0 + PROMPT_SUBMIT_ENTER_DELAY);
    assert!(!app.delayed_composer_writes.has_pending_for_panel(id));
    let composer = &app.panel_render_caches.conversation_composers[&id];
    assert_eq!(composer.draft.text, "East");
    assert_eq!(composer.history.len(), 1);
    assert_eq!(
        composer.submit_error(),
        Some(ComposerError::SubmitInProgress.to_string().as_str())
    );
}

#[test]
fn dispatch_checks_the_target_panel_even_when_a_second_action_is_already_in_flight() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let mut clock = TestClock::new(&ctx);
    let (first, north) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [36.0, 40.0],
        [760.0, 520.0],
    );
    let (second, east) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [36.0, 626.0],
        [760.0, 520.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, first);
    let _ = wait_for_doc(&ctx, &mut app, second);
    let action = |text: &str| ComposerAction::Submit {
        text: text.into(),
        attachments: Vec::new(),
    };
    app.execute_composer_actions(
        &ctx,
        first,
        vec![action("North"), action("South")],
        PanelAgentState::WaitingForInput,
    );
    app.execute_composer_actions(&ctx, second, vec![action("East")], PanelAgentState::WaitingForInput);
    app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
    assert_eq!(
        take_writes(&north),
        [b"\x1b[200~North\x1b[201~".to_vec(), b"\r".to_vec()]
    );
    assert_eq!(take_writes(&east), [b"\x1b[200~East\x1b[201~".to_vec(), b"\r".to_vec()]);
    assert_eq!(
        app.panel_render_caches.conversation_composers[&first].draft.text,
        "South"
    );
}
