//! The bubbles of the messages that wait for the agent, and their Edit, Delete and "Send now" (`CONV-356`).

use std::time::Duration;

use egui::{Event, FullOutput, Key, Modifiers, Rect};
use horizon_conversation::{AssetRef, ComposerAction, ComposerAttachment, ComposerDraft, PROMPT_SUBMIT_ENTER_DELAY};
use horizon_core::{Panel, PanelAgentState, PanelId, PanelKind, PanelView, STOP_POST_COOLDOWN};

use super::background_shell::{SyncedAway, synced_away_claude_panel};
use super::permission_card::CLAUDE_CMD_PERMISSION;
use super::refused_delivery::run_until;
use super::stop_recovery::{TestClock, working_claude_screen};
use super::{
    CapturedWrites, HorizonApp, WORKING_GROK_TRANSCRIPT, add_capturing_panel, app_with_flag, click_at, collect_texts,
    find_text_rect, frame, key_press, key_release, take_writes, wait_for_doc,
};

const NOTHING: [Vec<u8>; 0] = [];

fn panel_with_two_messages(ctx: &egui::Context, app: &mut HorizonApp) -> (PanelId, CapturedWrites) {
    app.minimap_visible = false;
    let (id, writes) = add_capturing_panel(
        app,
        PanelKind::Grok,
        WORKING_GROK_TRANSCRIPT,
        [40.0, 40.0],
        // The list of the messages gets a part of the height, and here it has room for two.
        [820.0, 760.0],
    );
    let _ = wait_for_doc(ctx, app, id);
    for text in ["Use blue", "Only the locks"] {
        send(ctx, app, text);
    }
    assert_eq!(take_writes(&writes), NOTHING);
    (id, writes)
}

fn send(ctx: &egui::Context, app: &mut HorizonApp, text: &str) {
    let _ = frame(ctx, app, vec![Event::Text(text.into())]);
    let _ = frame(ctx, app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = frame(ctx, app, vec![key_release(Key::Enter, Modifiers::NONE)]);
}

/// The app does the action of a click before its next frame.
fn settled(ctx: &egui::Context, app: &mut HorizonApp) -> FullOutput {
    let _ = frame(ctx, app, Vec::new());
    app.poll_delayed_composer_writes(ctx);
    frame(ctx, app, Vec::new())
}

fn texts(output: &FullOutput, exact: &str) -> Vec<Rect> {
    let all = collect_texts(output);
    all.into_iter()
        .filter(|(text, _)| text == exact)
        .map(|(_, rect)| rect)
        .collect()
}

fn click_text(ctx: &egui::Context, app: &mut HorizonApp, label: &str, index: usize) -> FullOutput {
    let output = settled(ctx, app);
    let found = texts(&output, label);
    let rect = found
        .get(index)
        .unwrap_or_else(|| panic!("{label} {index} in {:?}", collect_texts(&output)));
    let _ = click_at(ctx, app, rect.center());
    settled(ctx, app)
}

fn draft(app: &HorizonApp, id: PanelId) -> &str {
    &app.panel_render_caches.conversation_composers[&id].draft.text
}

#[test]
fn waiting_messages_stand_above_the_field_and_delete_removes_only_its_own() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let clock = TestClock::new(&ctx);
    let (id, writes) = panel_with_two_messages(&ctx, &mut app);
    let output = settled(&ctx, &mut app);

    let first = texts(&output, "Use blue")[0];
    let second = texts(&output, "Only the locks")[0];
    let title = texts(&output, "2 not sent yet")[0];
    assert!(first.bottom() < second.top() && second.bottom() < title.top());
    assert_eq!(texts(&output, "When Grok is done").len(), 1);
    assert_eq!(texts(&output, "Send all now").len(), 1);
    assert!(
        find_text_rect(&output, "queued").is_none(),
        "the list of the agent shows no message of the home"
    );
    let composer = &app.panel_render_caches.conversation_composers[&id];
    let field = composer.last_field_screen_rect().expect("the message field");
    assert!(title.bottom() < field.top());

    let output = click_text(&ctx, &mut app, "Delete", 0);
    assert!(texts(&output, "Use blue").is_empty());
    assert_eq!(texts(&output, "Only the locks").len(), 1);
    assert_eq!(texts(&output, "Not sent yet").len(), 1);
    assert_eq!(texts(&output, "Send now").len(), 1);
    let output = click_text(&ctx, &mut app, "Delete", 0);
    assert!(find_text_rect(&output, "ot sent").is_none());
    app.poll_delayed_composer_writes_at(&ctx, clock.now());
    assert_eq!(take_writes(&writes), NOTHING);
}

#[test]
fn edit_brings_the_message_into_an_empty_field_and_never_over_a_draft() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let _clock = TestClock::new(&ctx);
    let (id, writes) = panel_with_two_messages(&ctx, &mut app);

    let _ = frame(&ctx, &mut app, vec![Event::Text("Something else".into())]);
    let output = click_text(&ctx, &mut app, "Edit", 0);
    assert_eq!(draft(&app, id), "Something else");
    assert_eq!(texts(&output, "2 not sent yet").len(), 1, "the message waits");
    assert!(find_text_rect(&output, "The message field is in use").is_some());

    let composers = &mut app.panel_render_caches.conversation_composers;
    let composer = composers.get_mut(&id).expect("composer");
    composer.draft.set_text("").expect("an empty field");
    let output = click_text(&ctx, &mut app, "Edit", 0);
    assert_eq!(draft(&app, id), "Use blue");
    assert_eq!(texts(&output, "Not sent yet").len(), 1);

    // The changed message goes back into the queue, behind the other one.
    send(&ctx, &mut app, " and green");
    let output = settled(&ctx, &mut app);
    let (first, last) = (
        texts(&output, "Only the locks")[0],
        texts(&output, "Use blue and green")[0],
    );
    assert!(first.bottom() < last.top());
    assert_eq!(take_writes(&writes), NOTHING);
}

#[test]
fn send_all_now_stops_the_agent_and_a_stop_keeps_the_messages_with_their_own_line() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let mut clock = TestClock::new(&ctx);
    let (id, writes) = panel_with_two_messages(&ctx, &mut app);

    app.execute_composer_actions(&ctx, id, vec![ComposerAction::Interrupt], PanelAgentState::Working);
    assert_eq!(take_writes(&writes), [b"\x03".to_vec()], "the Stop key of Grok");
    let output = settled(&ctx, &mut app);
    assert_eq!(texts(&output, "2 not sent").len(), 1);
    assert_eq!(texts(&output, "You stopped the agent").len(), 1);

    // The agent works again, and a new message waits below the two that the Stop kept.
    send(&ctx, &mut app, "Count the gates");
    let output = settled(&ctx, &mut app);
    let (kept, new) = (texts(&output, "2 not sent")[0], texts(&output, "Count the gates")[0]);
    assert!(kept.bottom() < new.top());
    assert_eq!(texts(&output, "Not sent yet").len(), 1);

    clock.advance(STOP_POST_COOLDOWN);
    let _ = click_text(&ctx, &mut app, "Send all now", 0);
    assert_eq!(take_writes(&writes), [b"\x03".to_vec()], "the agent stops first");
    let panel = app.board.panel(id).expect("panel");
    let waiting = panel.message_queue().expect("queue").entries();
    assert_eq!(waiting.iter().filter(|message| message.kept).count(), 0);
}

#[test]
fn the_terminal_names_the_waiting_messages_and_one_click_shows_them() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let _clock = TestClock::new(&ctx);
    let (id, _writes) = panel_with_two_messages(&ctx, &mut app);
    app.board.panel_mut(id).expect("panel").set_view(PanelView::Terminal);

    assert_eq!(texts(&settled(&ctx, &mut app), "2 not sent yet").len(), 1);
    app.board
        .panel(id)
        .and_then(Panel::message_queue)
        .expect("queue")
        .keep_all();
    let output = click_text(&ctx, &mut app, "2 not sent", 0);
    let panel = app.board.panel(id).expect("panel");
    assert_eq!(panel.effective_view(true), PanelView::Conversation);
    assert_eq!(texts(&output, "Send all now").len(), 1);
}

#[test]
fn messages_behind_a_permission_wait_for_the_answer_and_have_no_button_to_send_them() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let _clock = TestClock::new(&ctx);
    let size = [820.0, 760.0];
    let (id, writes) = add_capturing_panel(&mut app, PanelKind::Claude, CLAUDE_CMD_PERMISSION, [40.0, 40.0], size);
    let _ = wait_for_doc(&ctx, &mut app, id);
    for text in ["Use blue", "Only the locks"] {
        let panel = app.board.panel_mut(id).expect("panel");
        let queued = panel.enqueue_home_message(text.into(), Vec::new(), None);
        queued.expect("the message waits");
    }
    let output = settled(&ctx, &mut app);
    assert_eq!(texts(&output, "2 not sent yet").len(), 1);
    assert_eq!(texts(&output, "When you have answered").len(), 1);
    assert!(texts(&output, "Send all now").is_empty());
    assert_eq!(texts(&output, "Delete").len(), 2);
    assert_eq!(take_writes(&writes), NOTHING);
}

#[test]
fn a_message_with_a_file_of_the_home_keeps_its_files_in_edit() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let _clock = TestClock::new(&ctx);
    let (id, _writes) = panel_with_two_messages(&ctx, &mut app);
    let mut with_file = ComposerDraft::new();
    with_file.set_text("Like this").expect("short");
    with_file
        .push_attachment(ComposerAttachment {
            asset: AssetRef::new("/srv/gate.png"),
            name: "gate.png".into(),
            byte_size: 28,
            is_image: true,
            upload_percent: None,
        })
        .expect("one picture");
    let panel = app.board.panel_mut(id).expect("panel");
    let files = vec![AssetRef::new("/srv/gate.png")];
    panel
        .enqueue_home_message("Like this".into(), files, Some(with_file.clone()))
        .expect("the message waits");

    let output = settled(&ctx, &mut app);
    assert_eq!(texts(&output, "Like this\n1 file").len(), 1);
    // A message of this computer has its whole draft, so its files come back too.
    let _ = click_text(&ctx, &mut app, "Edit", 2);
    assert_eq!(app.panel_render_caches.conversation_composers[&id].draft, with_file);
}

fn messages_at_home(pair: &SyncedAway) -> Vec<String> {
    let panel = pair.home_app.board.panel(PanelId(1)).expect("home panel");
    let messages = panel.message_queue().expect("queue").entries();
    messages.into_iter().map(|message| message.text).collect()
}

fn messages_on_away(pair: &SyncedAway) -> usize {
    pair.away_app.unsent_count(pair.away_panel_id).messages
}

/// The home works, and two messages wait there.
fn away_with_two_messages() -> SyncedAway {
    let mut pair = synced_away_claude_panel();
    pair.show_at_home(working_claude_screen(), "esc to interrupt");
    pair.away_app.board.focus(pair.away_panel_id);
    run_until(&mut pair, "the working agent on the away device", |pair| {
        pair.away_app.live_panel_agent_state(pair.away_panel_id, pair.t0) == Some(PanelAgentState::Working)
    });
    for (sent, text) in ["Use blue", "Only the locks"].into_iter().enumerate() {
        send(&pair.away_ctx, &mut pair.away_app, text);
        run_until(&mut pair, "the message in the queue of the home", |pair| {
            messages_on_away(pair) == sent + 1
        });
    }
    pair
}

#[test]
fn sync_away_device_shows_edits_and_deletes_the_messages_of_the_home() {
    let mut pair = away_with_two_messages();
    let output = settled(&pair.away_ctx, &mut pair.away_app);
    assert_eq!(texts(&output, "2 not sent yet").len(), 1);
    assert_eq!(texts(&output, "When Claude is done").len(), 1);

    let _ = click_text(&pair.away_ctx, &mut pair.away_app, "Edit", 0);
    assert_eq!(
        draft(&pair.away_app, pair.away_panel_id),
        "",
        "the home did not answer yet"
    );
    run_until(&mut pair, "the text in the field", |pair| {
        draft(&pair.away_app, pair.away_panel_id) == "Use blue"
    });
    assert_eq!(messages_at_home(&pair), ["Only the locks"]);
    let output = settled(&pair.away_ctx, &mut pair.away_app);
    assert!(texts(&output, "Delete").len() == 1, "the bubble is gone at once");

    let _ = click_text(&pair.away_ctx, &mut pair.away_app, "Delete", 0);
    run_until(&mut pair, "the empty queue", |pair| messages_on_away(pair) == 0);
    assert_eq!(messages_at_home(&pair), [] as [String; 0]);
    assert_eq!(pair.typed_at_home(), "");
}

#[test]
fn sync_send_now_that_comes_too_late_says_so_without_a_message() {
    let mut pair = away_with_two_messages();
    let _ = click_text(&pair.away_ctx, &mut pair.away_app, "Send all now", 0);
    // The turn ends at home just before the action arrives there.
    let panel = pair.home_app.board.panel(PanelId(1)).expect("home panel");
    let queue = panel.message_queue().expect("queue");
    for message in queue.entries() {
        assert!(queue.remove_by_id(message.id).is_some());
    }
    run_until(&mut pair, "the empty queue and the answer", |pair| {
        let composer = &pair.away_app.panel_render_caches.conversation_composers[&pair.away_panel_id];
        messages_on_away(pair) == 0 && composer.waiting.requests.is_empty()
    });
    let output = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
    let notice = texts(&output, "This message already went to the agent.");
    assert_eq!(notice.len(), 1, "{:?}", collect_texts(&output));
    assert_eq!(texts(&output, "Send all now"), []);
    assert_eq!(pair.typed_at_home(), "", "the agent works on");
}

#[test]
fn sync_send_now_of_an_away_device_stops_the_agent_and_sends_both_messages_together() {
    let mut pair = away_with_two_messages();
    let _ = click_text(&pair.away_ctx, &mut pair.away_app, "Send all now", 0);
    run_until(&mut pair, "the Stop key", |pair| pair.typed_at_home() == "\x1b");
    assert_eq!(messages_at_home(&pair).len(), 2);

    pair.show_at_home(super::stop_recovery::empty_claude_screen(), "Previous reply");
    run_until(&mut pair, "both messages", |pair| {
        pair.typed_at_home().contains("Use blue\n\nOnly the locks")
    });
    std::thread::sleep(PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(20));
    run_until(&mut pair, "the Enter", |pair| pair.typed_at_home().ends_with('\r'));
    run_until(&mut pair, "the empty queue", |pair| messages_on_away(pair) == 0);
}
