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
fn prompt_after_paste_cancels_the_final_enter_and_keeps_the_current_draft() {
    use super::stop_recovery::{empty_claude_screen, feed_screen, permission_claude_screen};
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

        feed_screen(&app, id, permission_claude_screen());
        let _ = wait_for_conversation(&ctx, &mut app, id, "permission", |conv| {
            conv.current().is_some_and(|doc| doc.permission_prompt.is_some())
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
            composer
                .submit_error()
                .is_some_and(|text| text.contains("before Enter was sent")),
            "expected the canceled Enter notice, got {:?}",
            composer.submit_error()
        );

        feed_screen(&app, id, empty_claude_screen());
        let _ = wait_for_conversation(&ctx, &mut app, id, "idle", |conv| {
            conv.current().is_some_and(|doc| doc.permission_prompt.is_none())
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

pub(super) const HOME_SIGN: &str = "Home offline. Check the connection.";

/// Draw the panels without a new board summary from the live subscriber. A test can thus set only one home offline.
pub(super) fn draw_with_the_cached_board(
    ctx: &egui::Context,
    app: &mut super::HorizonApp,
    events: Vec<Event>,
) -> egui::FullOutput {
    let mut input = super::raw_input(super::VIEWPORT, None);
    input.events = events;
    let mut out = ctx.run_ui(input, |ui| {
        let events = ui.input(|i| i.events.clone());
        app.terminal_keyboard_events = app.terminal_events_for_viewport(ui.ctx(), &events);
        app.render_panels(ui.ctx());
    });
    out.textures_delta.clear();
    out
}

#[test]
fn sync_composer_waits_for_its_own_home_through_enter_and_a_held_click() {
    let mut pair = super::background_shell::synced_away_claude_panel();
    pair.use_two_inputs();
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

    let draw = |app: &mut super::HorizonApp, events| draw_with_the_cached_board(ctx, app, events);
    // The hub still answers. The sign and the held composer follow the home of this panel.
    assert!(app.sync.subscriber().expect("connected").hub_supports_conversation());
    let out = draw(app, Vec::new());
    assert!(find_text_rect(&out, HOME_SIGN).is_some());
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
    assert!(find_text_rect(&draw(app, Vec::new()), HOME_SIGN).is_none());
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
    pair.use_two_inputs();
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
fn first_keystroke_in_a_full_transcript_does_not_repeat_the_delivery_preview() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let mut clock = TestClock::new(&ctx);
    let mut replay = "❯ Reading\r\n\r\n⏺ One line.\r\n\r\n".repeat(24).into_bytes();
    replay.extend_from_slice(IDLE_CLAUDE_TRANSCRIPT);
    let (id, writes) = add_capturing_panel(&mut app, PanelKind::Claude, &replay, [40.0, 40.0], [500.0, 510.0]);
    let _ = wait_for_doc(&ctx, &mut app, id);
    let _ = frame(&ctx, &mut app, vec![Event::Text("Bay".into())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
    let initial = frame(&ctx, &mut app, Vec::new());
    assert!(find_text_rect(&initial, "Sending · Bay").is_some());
    let first = frame(&ctx, &mut app, vec![Event::Text("Next".into())]);
    let painted = super::collect_texts(&first);
    assert!(
        painted.iter().filter(|(text, _)| text.contains("Sending")).count() <= 1,
        "{painted:?}"
    );
    let next = frame(&ctx, &mut app, Vec::new());
    assert!(find_text_rect(&next, "Sending").is_some());
    assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, "Next");
    assert_eq!(take_writes(&writes).len(), 1);
    app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
    assert_eq!(take_writes(&writes), [b"\r".to_vec()]);
}

#[test]
fn sync_mirrored_prompt_needs_both_receipts_and_never_replaces_the_later_draft() {
    use std::time::Duration;

    use crate::terminal_widget::set_test_stop_guard_now;

    let mut pair = super::background_shell::synced_away_claude_panel();
    pair.use_two_inputs();
    let (ctx, app, id) = (&pair.away_ctx, &mut pair.away_app, pair.away_panel_id);
    let status = |app: &mut super::HorizonApp| {
        let out = frame(ctx, app, Vec::new());
        super::collect_texts(&out)
            .into_iter()
            .map(|(text, _)| text)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let messages = |app: &super::HorizonApp| app.sync.subscriber().expect("subscriber").input_records().len();
    app.board.focus(id);
    let _ = frame(ctx, app, Vec::new());
    let mut clock = pair.t0;
    for count in 1..=2 {
        let _ = frame(ctx, app, vec![Event::Text("Bay".into())]);
        let _ = frame(ctx, app, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let _ = frame(ctx, app, vec![key_release(Key::Enter, Modifiers::NONE)]);
        assert!(app.panel_render_caches.conversation_composers[&id].deliveries.waiting());
        assert_eq!(messages(app), count * 2 - 1);
        let visible = status(app);
        assert!(visible.contains("Sending") && visible.contains("Bay"), "{visible}");
        clock += PROMPT_SUBMIT_ENTER_DELAY;
        set_test_stop_guard_now(ctx, Some(clock));
        app.poll_delayed_composer_writes_at(ctx, clock);
        assert!(!app.panel_render_caches.conversation_composers[&id].deliveries.waiting());
        assert_eq!(messages(app), count * 2);
        // The home can confirm the first prompt while a second one is being typed.
        // Confirm exact matching under controlled timing in the separate receipt test.
    }
    let _ = frame(ctx, app, vec![Event::Text("East".into())]);
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        let _ = frame(&pair.home_ctx, &mut pair.home_app, Vec::new());
        let shown = status(app);
        if shown.contains("Sent to terminal") {
            break;
        }
        assert!(Instant::now() < until, "waiting for all receipts, last frame {shown}");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, "East");
    set_test_stop_guard_now(ctx, Some(clock + Duration::from_secs(3)));
    assert!(!status(app).contains("Sent to terminal"));
    assert_eq!(messages(app), 4);
}

#[test]
fn sync_refused_delayed_enter_keeps_the_unsent_message_and_the_next_draft() {
    let mut pair = super::background_shell::synced_away_claude_panel();
    pair.use_two_inputs();
    let (ctx, app, id) = (&pair.away_ctx, &mut pair.away_app, pair.away_panel_id);
    app.board.focus(id);
    let _ = frame(ctx, app, Vec::new());
    let _ = frame(ctx, app, vec![Event::Text("First".into())]);
    let _ = frame(ctx, app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = frame(ctx, app, vec![key_release(Key::Enter, Modifiers::NONE)]);
    let _ = frame(ctx, app, vec![Event::Text("Second".into())]);
    assert!(app.panel_render_caches.conversation_composers[&id].deliveries.waiting());
    assert_eq!(app.sync.subscriber().expect("subscriber").input_records().len(), 1);
    app.sync
        .insert_pending_away_model_switch_for_test(id, 200, "test-model", "medium");
    app.poll_delayed_composer_writes_at(ctx, pair.t0 + PROMPT_SUBMIT_ENTER_DELAY);
    let composer = &app.panel_render_caches.conversation_composers[&id];
    assert!(!composer.deliveries.waiting());
    assert_eq!(composer.draft.text, "Second");
    assert!(
        composer.has_unsent_drafts(),
        "retain the first draft until the user checks the terminal"
    );
    assert!(!app.delayed_composer_writes.has_pending_for_panel(id));
    assert_eq!(app.sync.subscriber().expect("subscriber").input_records().len(), 1);
}

#[test]
fn sync_delayed_receipts_distinguish_equal_prompts_and_keep_unknown_separate() {
    use crate::conversation_composer::delivery::Deliveries;
    use horizon_core::sync::{
        SyncInputDelivery::{Delivered, Failed, Pending},
        SyncInputDispatch,
    };
    use std::time::Duration;

    let pair = super::background_shell::synced_away_claude_panel();
    let terminal = pair
        .away_app
        .board
        .panel(pair.away_panel_id)
        .and_then(|panel| panel.terminal())
        .expect("terminal");
    let mut draft = horizon_conversation::ComposerDraft::new();
    draft.set_text("Bay").expect("short draft");
    let mut state = Deliveries::new();
    for _ in 0..2 {
        let SyncInputDispatch::Tracked(paste) = terminal.write_input_with_receipt(b"Bay") else {
            panic!("tracked input");
        };
        state.begin(terminal.instance_id(), paste, &draft);
        assert!(state.finish(terminal.write_input_with_receipt(b"\r"), pair.t0));
    }
    let mut partial = [Delivered, Pending, Pending, Delivered].into_iter();
    let (shown, due) = state.resolve(None, true, pair.t0, |_| partial.next().expect("two pairs"));
    let shown = shown.expect("pending");
    assert_eq!((shown.label, shown.count, shown.text.as_str()), ("Sending", 2, "Bay"));
    let due = due.expect("deadline");
    assert_eq!(due, pair.t0 + Duration::from_secs(15));
    let (offline, _) = state.resolve(None, false, due, |_| Pending);
    assert_eq!(offline.expect("offline").label, "Waiting for network");
    let mut late = [Pending, Delivered, Delivered, Delivered].into_iter();
    let (shown, _) = state.resolve(None, true, due, |_| late.next().expect("late outcomes"));
    let shown = shown.expect("late");
    assert_eq!(
        (shown.label, shown.count, shown.text.as_str()),
        ("Delivery unknown", 1, "Bay")
    );
    let mut failed = state.clone();
    let refused = failed.resolve(None, true, due, |_| Failed).0.expect("warning");
    assert!(refused.label.contains("Check terminal") && refused.text.is_empty());
    let (confirmed, end) = state.resolve(None, true, due, |_| Delivered);
    let confirmed = confirmed.expect("confirmed");
    assert_eq!((confirmed.label, confirmed.text.as_str()), ("Sent to terminal", ""));
    assert!(
        state
            .resolve(None, true, end.expect("timeout"), |_| panic!("already complete"))
            .0
            .is_none()
    );
}

#[test]
fn sync_mirror_receipts_do_not_transfer_to_another_panel_or_terminal() {
    use horizon_core::sync::SyncInputDispatch;

    use crate::conversation_composer::delivery::Deliveries;

    let mut pair = super::background_shell::synced_away_claude_panel();
    let app = &mut pair.away_app;
    let id = pair.away_panel_id;
    let (node, panel) = app.sync.remote_panel_key(id).expect("key");
    let sub = app.sync.subscriber().expect("subscriber");
    let terminal = app
        .board
        .panel(id)
        .and_then(|panel| panel.terminal())
        .expect("terminal");
    let instance = terminal.instance_id();
    let target = Some((sub, node.as_str(), panel.as_str()));
    let mut draft = horizon_conversation::ComposerDraft::new();
    draft.set_text("Bay").expect("short draft");
    let mut state = Deliveries::default();
    let SyncInputDispatch::Tracked(paste) = terminal.write_input_with_receipt(b"Bay") else {
        panic!("expected tracked paste");
    };
    state.begin(instance, paste, &draft);
    assert!(state.can_finish(instance, target));
    assert!(!state.can_finish(instance, Some((sub, node.as_str(), "other"))));
    assert!(!state.can_finish(instance.wrapping_add(1), target));
    assert!(!state.can_finish(instance, None));
    assert!(state.finish(terminal.write_input_with_receipt(b"\r"), pair.t0));
    assert!(!format!("{state:?}").contains("Bay"));
    let mut other = state.clone();
    let unknown = other
        .notice(Some(instance), Some((sub, &node, "other")), None, pair.t0)
        .0
        .expect("unknown");
    assert!(unknown.label.contains("unknown") && unknown.text.is_empty());
    assert!(
        state
            .notice(Some(instance.wrapping_add(1)), target, None, pair.t0)
            .0
            .is_none()
    );
    assert!(state.notice(Some(instance), target, None, pair.t0).0.is_none());
    assert_eq!(sub.input_records().len(), 2);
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
