//! A second draft can exist by the time the first paste loses its Enter.

use egui::{Key, Modifiers};
use horizon_conversation::{AssetRef, ComposerAttachment, ComposerDraft, PROMPT_SUBMIT_ENTER_DELAY, StatusLine};
use horizon_core::{ConversationTextSize, PanelKind, PanelView};

use super::stop_recovery::{TestClock, empty_claude_screen, feed_screen, working_claude_screen};
use super::{
    add_capturing_panel, app_with_flag, click_at, find_text_rect, frame, key_press, key_release, take_writes,
    wait_for_conversation, wait_for_doc,
};

fn picture(text: &str, file: &str) -> ComposerDraft {
    let mut draft = ComposerDraft::new();
    draft.set_text(text).expect("short message");
    draft
        .push_attachment(ComposerAttachment {
            asset: AssetRef::new(file),
            name: file.into(),
            byte_size: 30,
            is_image: true,
            upload_percent: None,
        })
        .expect("one picture");
    draft
}

#[test]
fn canceled_enter_keeps_both_pictures_through_a_view_change() {
    for text in ["Same message", ""] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let mut clock = TestClock::new(&ctx);
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            empty_claude_screen(),
            [40.0, 40.0],
            [520.0, 440.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, id);
        let first = picture(text, "North.png");
        let next = picture("Same message", "East.png");
        let field = |app: &mut super::HorizonApp, draft: &ComposerDraft| {
            app.panel_render_caches
                .conversation_composers
                .get_mut(&id)
                .expect("editor")
                .draft = draft.clone();
        };
        field(&mut app, &first);
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let _ = frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
        assert_eq!(take_writes(&writes), [first.validate_submit().expect("paste").initial]);
        field(&mut app, &next);
        feed_screen(&app, id, working_claude_screen());
        let _ = wait_for_conversation(&ctx, &mut app, id, "working", |conv| {
            conv.current()
                .is_some_and(|doc| doc.status.as_ref().is_some_and(StatusLine::is_active_work))
        });
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
        assert!(!app.delayed_composer_writes.has_pending_for_panel(id));
        assert_eq!(app.panel_render_caches.conversation_composers[&id].draft, next);

        for (tab, view) in [
            ("Terminal", PanelView::Terminal),
            ("Conversation", PanelView::Conversation),
        ] {
            let output = frame(&ctx, &mut app, Vec::new());
            let tab = find_text_rect(&output, tab).expect("view tab");
            let _ = click_at(&ctx, &mut app, tab.center());
            assert_eq!(app.board.panel(id).expect("panel").effective_view(true), view);
        }
        feed_screen(&app, id, empty_claude_screen());
        let _ = wait_for_conversation(&ctx, &mut app, id, "idle", |conv| {
            conv.current().is_some_and(|doc| doc.status.is_none())
        });
        assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
        for (key, expected) in [(Key::ArrowUp, &first), (Key::ArrowDown, &next)] {
            let _ = frame(&ctx, &mut app, vec![key_press(key, Modifiers::NONE)]);
            let _ = frame(&ctx, &mut app, vec![key_release(key, Modifiers::NONE)]);
            assert_eq!(&app.panel_render_caches.conversation_composers[&id].draft, expected);
            assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
        }
        let _ = frame(
            &ctx,
            &mut app,
            vec![
                key_press(Key::ArrowUp, Modifiers::NONE),
                key_press(Key::Enter, Modifiers::NONE),
            ],
        );
        let _ = frame(
            &ctx,
            &mut app,
            vec![
                key_release(Key::ArrowUp, Modifiers::NONE),
                key_release(Key::Enter, Modifiers::NONE),
            ],
        );
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
        assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
        assert_eq!(app.panel_render_caches.conversation_composers[&id].draft, first);
        for expected in [next, first] {
            let output = frame(&ctx, &mut app, Vec::new());
            let swap = find_text_rect(&output, "Swap drafts").expect("first picture is still available");
            let _ = click_at(&ctx, &mut app, swap.center());
            assert_eq!(app.panel_render_caches.conversation_composers[&id].draft, expected);
            app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
            assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
        }
    }
}

#[test]
fn narrow_panels_can_swap_complete_drafts_beside_the_file_count_and_stop() {
    for (width, height, zoom, percent) in [
        (320.0, 220.0, 1.0, 200),
        (320.0, 220.0, 0.5, 200),
        (380.0, 236.0, 0.75, 175),
        (700.0, 480.0, 1.0, 100),
    ] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        ctx.set_fonts(crate::app::bootstrap::configure_fonts());
        app.canvas_view.set_zoom(zoom);
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            working_claude_screen(),
            [40.0, 40.0],
            [width, height],
        );
        let _ = app
            .board
            .panel_mut(id)
            .expect("panel")
            .set_conversation_text_size(ConversationTextSize::from_percent(percent));
        let _ = wait_for_doc(&ctx, &mut app, id);
        let first = picture("North", "North.png");
        let mut next = picture("East", "East.png");
        if zoom < 1.0 {
            for index in 1..10 {
                next.push_attachment(picture("East", &format!("East{index}.png")).attachments.remove(0))
                    .expect("ten pictures");
            }
        }
        let field = app
            .panel_render_caches
            .conversation_composers
            .get_mut(&id)
            .expect("editor");
        field.draft = next.clone();
        field.keep_after_canceled_enter(&ctx, false, first.clone());
        field.request_focus();
        for _ in 0..4 {
            let _ = frame(&ctx, &mut app, vec![]);
        }
        let output = frame(&ctx, &mut app, Vec::new());
        let field = &app.panel_render_caches.conversation_composers[&id];
        let body = app.terminal_body_screen_rects[&id].expand(0.5);
        let swap = find_text_rect(&output, "Swap")
            .or_else(|| find_text_rect(&output, "↔"))
            .unwrap_or_else(|| panic!("no swap, {width} {zoom}"));
        let send = field.last_send_button_screen_rect().expect("Send");
        let stop = field.last_stop_button_screen_rect().expect("Stop");
        let model = field.last_model_chip_screen_rect().expect("Model");
        let tray = field.last_tray_count_screen_rect();
        for control in [send, stop, model, swap].into_iter().chain(tray) {
            assert!(body.contains_rect(control), "{width} {zoom} {control:?} in {body:?}");
        }
        assert!(model.right() <= swap.left() && swap.right() <= stop.left());
        if width <= 320.0 {
            let count = tray.expect("attachment count");
            assert!(swap.right() <= count.left() && count.right() <= stop.left());
        }
        let _ = click_at(&ctx, &mut app, swap.center());
        assert_eq!(app.panel_render_caches.conversation_composers[&id].draft, first);
        app.panel_render_caches
            .conversation_composers
            .get_mut(&id)
            .expect("editor")
            .draft = ComposerDraft::new();
        let _ = frame(&ctx, &mut app, Vec::new());
        let output = frame(&ctx, &mut app, Vec::new());
        let restore = find_text_rect(&output, "Restore")
            .or_else(|| find_text_rect(&output, "↔"))
            .expect("restore");
        let _ = click_at(&ctx, &mut app, restore.center());
        assert_eq!(app.panel_render_caches.conversation_composers[&id].draft, next);
        let output = frame(&ctx, &mut app, Vec::new());
        assert!(find_text_rect(&output, "Swap").is_none());
        assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
    }
}

#[test]
fn checking_a_file_holds_the_current_draft_until_its_tile_is_ready() {
    let (temp, ctx, mut app) = app_with_flag(true);
    let (id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        empty_claude_screen(),
        [40.0, 40.0],
        [520.0, 440.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, id);
    let field = app
        .panel_render_caches
        .conversation_composers
        .get_mut(&id)
        .expect("editor");
    field.draft.set_text("East").expect("second message");
    let north = picture("North", "North.png");
    field.keep_after_canceled_enter(&ctx, false, north.clone());
    let file = temp.path().join("East.png");
    std::fs::write(&file, b"synthetic picture").expect("temporary picture");
    assert!(app.deliver_clipboard_image_to_conversation_composer(&ctx, id, file));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let result = loop {
        if let Some(result) = app.composer_attachments.take_finished().pop() {
            break result;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    };
    let swap = |app: &mut super::HorizonApp| {
        let _ = frame(&ctx, app, Vec::new());
        let output = frame(&ctx, app, Vec::new());
        let control = find_text_rect(&output, "Swap").expect("saved draft");
        let _ = click_at(&ctx, app, control.center());
    };
    swap(&mut app);
    let field = app
        .panel_render_caches
        .conversation_composers
        .get_mut(&id)
        .expect("editor");
    assert_eq!(field.draft.text, "East");
    assert_eq!(field.draft.attachments.len(), 0);
    app.composer_attachments.apply_result(result, field);
    let east = field.draft.clone();
    assert_eq!(east.attachments.len(), 1);
    assert_eq!(east.attachments[0].name, "East.png");
    swap(&mut app);
    assert_eq!(app.panel_render_caches.conversation_composers[&id].draft, north);
    swap(&mut app);
    assert_eq!(app.panel_render_caches.conversation_composers[&id].draft, east);
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
}

#[test]
fn releasing_send_after_a_keyboard_swap_cannot_submit_the_other_picture() {
    for release_with_key in [false, true] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            empty_claude_screen(),
            [40.0, 40.0],
            [520.0, 440.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, id);
        let field = app
            .panel_render_caches
            .conversation_composers
            .get_mut(&id)
            .expect("editor");
        field.draft = picture("East", "East.png");
        let first = picture("North", "North.png");
        field.keep_after_canceled_enter(&ctx, false, first.clone());
        field.request_focus();
        for _ in 0..3 {
            let _ = frame(&ctx, &mut app, Vec::new());
        }
        let pos = app.panel_render_caches.conversation_composers[&id]
            .last_send_button_screen_rect()
            .expect("Send")
            .center();
        let pointer = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let _ = frame(&ctx, &mut app, vec![egui::Event::PointerMoved(pos), pointer(true)]);
        let mut events = vec![key_press(Key::ArrowUp, Modifiers::NONE)];
        if release_with_key {
            events.push(pointer(false));
        }
        let _ = frame(&ctx, &mut app, events);
        let mut events = vec![key_release(Key::ArrowUp, Modifiers::NONE)];
        if !release_with_key {
            events.push(pointer(false));
        }
        let _ = frame(&ctx, &mut app, events);
        assert_eq!(
            take_writes(&writes),
            Vec::<Vec<u8>>::new(),
            "release with key {release_with_key}"
        );
        assert_eq!(app.panel_render_caches.conversation_composers[&id].draft, first);
        assert!(
            app.panel_render_caches.conversation_composers[&id].has_focus(&ctx),
            "focus on release with key {release_with_key}"
        );
        assert!(!app.delayed_composer_writes.has_pending_for_panel(id));
    }
}
