//! The file writer completes independently of the input frame.

use std::time::{Duration, Instant};

use egui::{Color32, ColorImage, Event, Key, Modifiers};
use horizon_conversation::PROMPT_SUBMIT_ENTER_DELAY;
use horizon_core::{PanelId, PanelKind, PanelView};

use super::{
    IDLE_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag, click_at, frame, key_press, key_release,
    stop_recovery::TestClock, take_writes, wait_for_attachment_count, wait_for_doc,
};
use crate::clipboard_image::ClipboardImages;

fn with_text(ctx: &egui::Context, app: &mut super::HorizonApp) -> (PanelId, super::CapturedWrites) {
    app.minimap_visible = false;
    app.root_viewport_stabilizer = None;
    let (id, writes) = add_capturing_panel(
        app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [440.0, 560.0],
    );
    let _ = wait_for_doc(ctx, app, id);
    let _ = frame(ctx, app, vec![Event::Text("East".into())]);
    (id, writes)
}

fn paste(ctx: &egui::Context, app: &mut super::HorizonApp) -> (PanelId, super::CapturedWrites, ClipboardImages) {
    let (id, writes) = with_text(ctx, app);
    let image = ColorImage::filled([3, 3], Color32::BLUE);
    let _ = frame(ctx, app, vec![Event::PasteImage(image.into())]);
    // Keep the worker's reply outside the next frames, even if the PNG is ready.
    let pending = std::mem::replace(&mut app.clipboard_images, ClipboardImages::new());
    (id, writes, pending)
}

#[test]
fn a_view_switch_before_the_picture_is_ready_cannot_type_a_path() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (id, writes, pending) = paste(&ctx, &mut app);
    app.toggle_focused_panel_conversation_view(&ctx);
    let _ = frame(&ctx, &mut app, vec![]);
    assert_eq!(
        app.board.panel(id).expect("panel").effective_view(true),
        PanelView::Terminal
    );
    app.clipboard_images = pending;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = frame(&ctx, &mut app, vec![]);
        assert_eq!(
            take_writes(&writes),
            Vec::<Vec<u8>>::new(),
            "a draft image reached the terminal"
        );
        if !app.panel_render_caches.conversation_composers[&id]
            .draft
            .attachments
            .is_empty()
        {
            break;
        }
        assert!(Instant::now() < deadline, "missing tile");
        std::thread::yield_now();
    }
    app.toggle_focused_panel_conversation_view(&ctx);
    let _ = frame(&ctx, &mut app, vec![]);
    let form = &app.panel_render_caches.conversation_composers[&id];
    assert_eq!(form.draft.text, "East");
    assert_eq!(form.draft.attachments.len(), 1);
    assert!(form.draft.attachments[0].is_image);
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
}

fn send_during_paste(click: bool) {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let mut timer = TestClock::new(&ctx);
    let (id, writes, pending) = paste(&ctx, &mut app);
    let _ = frame(&ctx, &mut app, vec![]);
    if click {
        let send = app.panel_render_caches.conversation_composers[&id]
            .last_send_button_screen_rect()
            .expect("Send")
            .center();
        let _ = frame(&ctx, &mut app, vec![Event::PointerMoved(send)]);
        let _ = click_at(&ctx, &mut app, send);
    } else {
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let _ = frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
    }
    app.poll_delayed_composer_writes_at(&ctx, timer.advance(PROMPT_SUBMIT_ENTER_DELAY));
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new(), "sent without the image");
    let form = &app.panel_render_caches.conversation_composers[&id];
    assert_eq!(form.draft.text, "East");
    assert_eq!(form.history.len(), 0);
    assert!(form.submit_error().is_some_and(|s| s.contains("paste")));
    app.clipboard_images = pending;
    wait_for_attachment_count(&ctx, &mut app, id, 1);
    let _ = frame(&ctx, &mut app, vec![]);
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
    let form = &app.panel_render_caches.conversation_composers[&id];
    assert_eq!(form.draft.text, "East");
    assert!(form.draft.attachments[0].is_image);
    let expected = form.draft.validate_submit().expect("valid draft").initial;
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    app.poll_delayed_composer_writes_at(&ctx, timer.advance(PROMPT_SUBMIT_ENTER_DELAY));
    assert_eq!(take_writes(&writes), [expected, b"\r".to_vec()]);
}

#[test]
fn enter_cannot_split_a_file_that_is_being_checked_from_its_text() {
    let (temp, ctx, mut app) = app_with_flag(true);
    let mut timer = TestClock::new(&ctx);
    let (id, writes) = with_text(&ctx, &mut app);
    let path = temp.path().join("notes.txt");
    std::fs::write(&path, "tide").expect("file");
    assert!(app.deliver_files_to_conversation_composer(&ctx, id, &[super::dropped_file(path)], true));
    // Keep the reply of the size check outside the next frames, as on a slow folder.
    let checking = std::mem::replace(
        &mut app.composer_attachments,
        crate::app::conversation_attachment_stager::ComposerAttachmentStager::new(),
    );
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
    app.poll_delayed_composer_writes_at(&ctx, timer.advance(PROMPT_SUBMIT_ENTER_DELAY));
    let sent = take_writes(&writes);
    app.composer_attachments = checking;
    wait_for_attachment_count(&ctx, &mut app, id, 1);
    let form = &app.panel_render_caches.conversation_composers[&id];
    assert_eq!(
        sent,
        Vec::<Vec<u8>>::new(),
        "sent without the file, next draft {:?}",
        form.draft
    );
    assert_eq!(form.draft.text, "East");
    let whole = form.draft.validate_submit().expect("valid draft").initial;
    let _ = frame(&ctx, &mut app, vec![]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    app.poll_delayed_composer_writes_at(&ctx, timer.advance(PROMPT_SUBMIT_ENTER_DELAY));
    assert_eq!(take_writes(&writes), [whole, b"\r".to_vec()]);
}

#[test]
fn enter_cannot_split_a_pasted_image_from_its_text() {
    send_during_paste(false);
}

#[test]
fn click_cannot_split_a_pasted_image_from_its_text() {
    send_during_paste(true);
}

#[test]
fn releasing_send_on_the_image_frame_cannot_split_a_draft() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (id, writes) = with_text(&ctx, &mut app);
    let _ = frame(&ctx, &mut app, vec![]);
    let pos = app.panel_render_caches.conversation_composers[&id]
        .last_send_button_screen_rect()
        .expect("Send")
        .center();
    let pointer = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let _ = frame(&ctx, &mut app, vec![Event::PointerMoved(pos)]);
    let _ = frame(&ctx, &mut app, vec![pointer(true)]);
    let image = ColorImage::filled([3, 3], Color32::BLUE);
    let _ = frame(&ctx, &mut app, vec![Event::PasteImage(image.into()), pointer(false)]);
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
    wait_for_attachment_count(&ctx, &mut app, id, 1);
    let form = &app.panel_render_caches.conversation_composers[&id];
    assert_eq!(form.draft.text, "East");
    assert_eq!(form.history.len(), 0);
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
}

#[test]
fn an_unrelated_panel_can_send_and_saving_pictures_keep_their_order() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (id, writes, first) = paste(&ctx, &mut app);
    let _ = frame(
        &ctx,
        &mut app,
        vec![Event::PasteImage(ColorImage::filled([2, 1], Color32::GREEN).into())],
    );
    wait_for_attachment_count(&ctx, &mut app, id, 1);
    let second = app.panel_render_caches.conversation_composers[&id].draft.attachments[0].clone();
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
    let (other, other_writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [560.0, 40.0],
        [440.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, other);
    let _ = frame(&ctx, &mut app, vec![Event::Text("West".into())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert_eq!(take_writes(&other_writes), [b"\x1b[200~West\x1b[201~".to_vec()]);
    let _second_store = std::mem::replace(&mut app.clipboard_images, first);
    wait_for_attachment_count(&ctx, &mut app, id, 2);
    let form = &app.panel_render_caches.conversation_composers[&id];
    assert_eq!(form.draft.attachments[1], second);
    assert_ne!(form.draft.attachments[0], second);
    assert_eq!(form.draft.text, "East");
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
    assert!(app.panel_render_caches.conversation_composers[&other].draft.is_empty());
}

#[test]
fn sync_a_pending_draft_picture_stays_a_tile_in_terminal_view() {
    let mut pair = super::background_shell::synced_away_claude_panel();
    let (ctx, app, id) = (&pair.away_ctx, &mut pair.away_app, pair.away_panel_id);
    app.board.focus(id);
    let _ = frame(ctx, app, vec![]);
    let before = app.sync.test_input_record_count();
    let _ = frame(ctx, app, vec![Event::Text("East".into())]);
    let image = ColorImage::filled([2, 2], Color32::BLUE);
    let _ = frame(ctx, app, vec![Event::PasteImage(image.into())]);
    app.toggle_focused_panel_conversation_view(ctx);
    assert_eq!(
        app.board.panel(id).expect("mirror").effective_view(true),
        PanelView::Terminal
    );
    // Inspect the destination before a subsequent frame can reject the upload.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.apply_clipboard_image_pastes(ctx);
        app.poll_composer_attachments();
        let form = &app.panel_render_caches.conversation_composers[&id];
        if !form.draft.attachments.is_empty() {
            assert_eq!(form.draft.text, "East");
            assert!(form.draft.attachments[0].is_image);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "a draft image cannot become a terminal upload"
        );
        std::thread::yield_now();
    }
    assert_eq!(app.sync.test_input_record_count(), before);
}

#[test]
fn the_size_check_keeps_the_hold_and_a_late_result_cannot_enter_a_new_draft() {
    let (temp, ctx, mut app) = app_with_flag(true);
    let (id, writes) = with_text(&ctx, &mut app);
    let file = temp.path().join("photo.png");
    std::fs::write(&file, b"example").expect("temporary picture");
    let field = app.panel_render_caches.conversation_composers.get_mut(&id).unwrap();
    let seq = app.composer_attachments.reserve(&ctx, field);
    app.composer_attachments
        .picture_written(&ctx, field, id, seq, Some(file));
    field.update_submit_hold(None, false);
    assert!(field.waiting_for_paste());
    // Hold back delivery of the stat result until the panel's own deadline.
    let deadline = Instant::now() + Duration::from_secs(10);
    let result = loop {
        if let Some(result) = app.composer_attachments.take_finished().pop() {
            break result;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    };
    field.expire_attachments_at(Instant::now() + Duration::from_secs(15));
    assert!(field.submit_error().is_some_and(|s| s.contains("timed out")));
    field.update_submit_hold(None, false);
    assert!(!field.waiting_for_paste());
    field.draft.text = "West".into();
    app.composer_attachments.apply_result(result, field);
    assert_eq!(field.draft.text, "West");
    assert_eq!(field.draft.attachments.len(), 0);
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
}

#[test]
fn a_failed_image_write_keeps_the_text_and_releases_the_hold() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (id, writes) = with_text(&ctx, &mut app);
    let field = app.panel_render_caches.conversation_composers.get_mut(&id).unwrap();
    let seq = app.composer_attachments.reserve(&ctx, field);
    app.composer_attachments.picture_written(&ctx, field, id, seq, None);
    assert_eq!(field.draft.text, "East");
    assert!(field.submit_error().is_some_and(|s| s.contains("save")));
    field.update_submit_hold(None, false);
    assert!(!field.waiting_for_paste());
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
}

#[test]
fn a_stale_writer_cannot_finish_a_paste_on_a_reused_panel() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (id, writes) = with_text(&ctx, &mut app);
    let field = app.panel_render_caches.conversation_composers.get_mut(&id).unwrap();
    let old = app.composer_attachments.reserve(&ctx, field);
    app.composer_attachments.clear_panel(id);
    *field = crate::conversation_composer::ComposerWidgetState::default();
    field.draft.text = "West".into();
    let new = app.composer_attachments.reserve(&ctx, field);
    app.composer_attachments.picture_written(&ctx, field, id, old, None);
    assert!(field.expects_attachment(new));
    assert!(field.submit_error().is_none());
    assert_eq!(field.draft.text, "West");
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
}
