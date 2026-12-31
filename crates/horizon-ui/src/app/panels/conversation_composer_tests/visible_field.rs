//! Input belongs to the field until a deliberate terminal handoff.

use super::{
    IDLE_CLAUDE_TRANSCRIPT, REFUSES_WHILE_WORKING, WORKING_GROK_TRANSCRIPT, add_capturing_panel, app_with_flag, frame,
    key_press, key_release, stop_recovery::TestClock, take_writes, wait_for_attachment_count, wait_for_doc,
};
use egui::{Color32, ColorImage, Event, ImeEvent, Key, Modifiers};
use horizon_conversation::PROMPT_SUBMIT_ENTER_DELAY;
use horizon_core::{PanelId, PanelKind};

mod enter_order;

fn blur(ctx: &egui::Context, app: &mut super::HorizonApp, id: PanelId) {
    app.panel_render_caches
        .conversation_composers
        .get_mut(&id)
        .expect("field")
        .release_focus(ctx);
    let _ = frame(ctx, app, vec![]);
    assert!(!app.panel_render_caches.conversation_composers[&id].has_focus(ctx));
}

fn blurred_draft(ctx: &egui::Context, app: &mut super::HorizonApp) -> (PanelId, super::CapturedWrites) {
    let (id, writes) = add_capturing_panel(
        app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(ctx, app, id);
    let _ = frame(ctx, app, vec![Event::Text("keep".into())]);
    blur(ctx, app, id);
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
    (id, writes)
}

fn enter() -> Event {
    key_press(Key::Enter, Modifiers::NONE)
}

#[test]
fn first_edit_after_blur_is_local_even_with_enter_in_the_same_frame() {
    for (events, expected) in [
        (vec![], ""),
        (vec![Event::Text("x".into())], "x"),
        (
            vec![key_press(Key::Space, Modifiers::NONE), Event::Text(" ".into())],
            " ",
        ),
        (vec![Event::Paste("two\nlines".into())], "two\nlines"),
        (vec![Event::Ime(ImeEvent::Commit("秋".into()))], "秋"),
        (
            vec![
                Event::Ime(ImeEvent::Preedit {
                    text: "はる".into(),
                    active_range_chars: None,
                }),
                Event::Ime(ImeEvent::Commit("春".into())),
            ],
            "春",
        ),
    ] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let mut clock = TestClock::new(&ctx);
        let (id, writes) = blurred_draft(&ctx, &mut app);
        let mut edit = events;
        edit.push(enter());
        let _ = frame(&ctx, &mut app, edit);
        let mut repeat = enter();
        if let Event::Key { repeat, .. } = &mut repeat {
            *repeat = true;
        }
        let _ = frame(&ctx, &mut app, vec![repeat]);
        let _ = frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
        assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new(), "{expected:?}");
        let composer = &app.panel_render_caches.conversation_composers[&id];
        assert!(composer.has_focus(&ctx));
        assert_eq!(composer.draft.text, format!("keep{expected}"));
        assert_eq!(composer.submit_error(), Some("Draft kept. Press Enter again to send."));
        let _ = frame(&ctx, &mut app, vec![enter()]);
        assert_eq!(
            take_writes(&writes),
            [format!("\x1b[200~keep{expected}\x1b[201~").into_bytes()]
        );
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
        assert_eq!(take_writes(&writes), [b"\r".to_vec()]);
    }
}

#[test]
fn first_image_after_blur_stays_with_its_original_draft() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (id, writes) = blurred_draft(&ctx, &mut app);
    let image = ColorImage::filled([3, 3], Color32::BLUE);
    let _ = frame(&ctx, &mut app, vec![Event::PasteImage(image.into()), enter()]);
    wait_for_attachment_count(&ctx, &mut app, id, 1);
    let composer = &app.panel_render_caches.conversation_composers[&id];
    assert!(composer.draft.attachments[0].is_image);
    assert_eq!(composer.draft.text, "keep");
    assert!(composer.has_focus(&ctx));
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
}

#[test]
fn busy_panel_takes_first_text_without_forwarding_enter() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (id, writes) = add_capturing_panel(
        &mut app,
        REFUSES_WHILE_WORKING,
        WORKING_GROK_TRANSCRIPT,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, id);
    app.panel_render_caches
        .conversation_composers
        .get_mut(&id)
        .expect("composer")
        .test_disable_working_queue = true;
    blur(&ctx, &mut app, id);
    let _ = take_writes(&writes);
    let _ = frame(&ctx, &mut app, vec![Event::Text("wait".into())]);
    let _ = frame(&ctx, &mut app, vec![enter()]);
    assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, "wait");
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
}

#[test]
fn deliberate_terminal_keys_end_at_a_view_or_panel_switch() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (other, other_writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [540.0, 560.0],
    );
    let (id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [620.0, 40.0],
        [540.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, other);
    let _ = wait_for_doc(&ctx, &mut app, id);
    let _ = frame(&ctx, &mut app, vec![Event::Text("keep".into())]);
    let _ = take_writes(&writes);
    let _ = take_writes(&other_writes);
    for switch_view in [true, false] {
        if switch_view {
            blur(&ctx, &mut app, id);
        }
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::CTRL)]);
        let _ = frame(&ctx, &mut app, vec![key_release(Key::Escape, Modifiers::CTRL)]);
        let _ = frame(&ctx, &mut app, vec![Event::Text("x".into())]);
        assert_eq!(take_writes(&writes), [b"x".to_vec()]);
        if switch_view {
            app.toggle_focused_panel_conversation_view(&ctx);
            let _ = frame(&ctx, &mut app, vec![]);
            let _ = frame(&ctx, &mut app, vec![Event::Text("v".into())]);
            assert_eq!(take_writes(&writes), [b"v".to_vec()]);
            app.toggle_focused_panel_conversation_view(&ctx);
        } else {
            app.focus_panel_and_sync_composer(other);
            let _ = frame(&ctx, &mut app, vec![Event::Text("other".into())]);
            assert_eq!(
                app.panel_render_caches.conversation_composers[&other].draft.text,
                "other"
            );
            app.focus_panel_and_sync_composer(id);
        }
        let _ = frame(&ctx, &mut app, vec![Event::Text("a".into()), enter()]);
        let _ = frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
        assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new(), "view switch {switch_view}");
        assert_eq!(take_writes(&other_writes), Vec::<Vec<u8>>::new());
    }
    assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, "keepaa");
}

#[test]
fn typing_after_a_blur_does_not_choose_an_option() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let ansi = super::QUESTION_MULTI_FIXTURE.replace('\n', "\r\n");
    let (id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        ansi.as_bytes(),
        [40.0, 40.0],
        [760.0, 680.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, id);
    blur(&ctx, &mut app, id);
    let _ = take_writes(&writes);
    for (key, text) in [(Key::Space, " "), (Key::Num2, "2")] {
        let _ = frame(
            &ctx,
            &mut app,
            vec![key_press(key, Modifiers::NONE), Event::Text(text.into())],
        );
    }
    let _ = frame(&ctx, &mut app, vec![enter()]);
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
    assert!(app.panel_render_caches.conversation_composers[&id].draft.is_empty());
}

#[test]
fn first_digit_beside_a_waiting_preview_edits_the_message_without_opening_the_form() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let waiting = include_str!("../../../../../horizon-conversation/tests/fixtures/codex-queued.pty")
        .split_inclusive("\x1b[?2026l")
        .next()
        .expect("waiting");
    let (id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Codex,
        waiting.as_bytes(),
        [40.0, 40.0],
        [996.0, 614.0],
    );
    let shown = wait_for_doc(&ctx, &mut app, id);
    assert!(super::find_text_rect(&shown, "Answer").is_some());
    blur(&ctx, &mut app, id);
    let _ = take_writes(&writes);
    let _ = frame(
        &ctx,
        &mut app,
        vec![key_press(Key::Num2, Modifiers::NONE), Event::Text("2".into()), enter()],
    );
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
    assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, "2");
}

// The native selection worker is specific to Linux.
#[cfg(target_os = "linux")]
mod wayland {
    use super::super::{HorizonApp, VIEWPORT, raw_input, run_app_frame_with_input};
    use super::*;

    fn native_frame(ctx: &egui::Context, app: &mut HorizonApp, events: Vec<Event>) {
        let mut input = raw_input(VIEWPORT, None);
        input.events = events;
        eframe::App::raw_input_hook(app, ctx, &mut input);
        let _ = run_app_frame_with_input(ctx, app, input);
    }

    fn request(ctx: &egui::Context, app: &mut HorizonApp) -> u64 {
        app.observed_keyboard_inputs.set_wayland_backend(true);
        app.observed_keyboard_inputs.native_window_seen(10);
        app.observed_keyboard_inputs.native_focus(10, true);
        native_frame(ctx, app, vec![]);
        app.observed_keyboard_inputs
            .native_paste_request(10)
            .expect("focused recipient")
    }

    #[test]
    fn a_choice_card_does_not_send_a_native_text_fallback() {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let ansi = super::super::QUESTION_MULTI_FIXTURE.replace('\n', "\r\n");
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            ansi.as_bytes(),
            [40.0, 40.0],
            [760.0, 680.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, id);
        blur(&ctx, &mut app, id);
        let _ = take_writes(&writes);
        let observed = app.observed_keyboard_inputs.clone();
        observed.set_wayland_backend(true);
        observed.native_window_seen(10);
        observed.native_focus(10, true);
        native_frame(&ctx, &mut app, vec![]);
        assert!(observed.native_paste_request(10).is_none());
        native_frame(&ctx, &mut app, vec![Event::Paste("2".into())]);
        assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
        assert!(app.panel_render_caches.conversation_composers[&id].draft.is_empty());
    }

    #[test]
    fn enter_during_a_native_paste_keeps_the_draft_until_a_fresh_send() {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let (id, writes) = blurred_draft(&ctx, &mut app);
        let mut clock = TestClock::new(&ctx);
        app.panel_render_caches
            .conversation_composers
            .get_mut(&id)
            .unwrap()
            .request_focus();
        let token = request(&ctx, &mut app);
        assert!(app.panel_render_caches.conversation_composers[&id].has_focus(&ctx));
        native_frame(&ctx, &mut app, vec![enter()]);
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
        assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
        let field = &app.panel_render_caches.conversation_composers[&id];
        assert_eq!(field.draft.text, "keep");
        assert!(field.submit_error().is_some_and(|s| s.contains("paste")));
        app.observed_keyboard_inputs.native_paste_text(token, " map".into());
        native_frame(&ctx, &mut app, vec![]);
        assert!(
            app.panel_render_caches.conversation_composers[&id]
                .submit_error()
                .is_none()
        );
        let mut repeated = enter();
        if let Event::Key { repeat, .. } = &mut repeated {
            *repeat = true;
        }
        native_frame(&ctx, &mut app, vec![repeated]);
        native_frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
        assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
        let field = &app.panel_render_caches.conversation_composers[&id];
        assert_eq!(field.draft.text, "keep map");
        assert_eq!(field.submit_error(), Some("Draft kept. Press Enter again to send."));
        native_frame(&ctx, &mut app, vec![enter()]);
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
        assert_eq!(
            take_writes(&writes),
            [b"\x1b[200~keep map\x1b[201~".to_vec(), b"\r".to_vec()]
        );
    }

    #[test]
    fn only_a_live_native_request_for_this_field_blocks_send() {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let (id, writes) = blurred_draft(&ctx, &mut app);
        let mut clock = TestClock::new(&ctx);
        app.panel_render_caches
            .conversation_composers
            .get_mut(&id)
            .unwrap()
            .request_focus();
        // An offline notice must not hide the need to release Enter on reconnect.
        let field = app.panel_render_caches.conversation_composers.get_mut(&id).unwrap();
        field.update_submit_hold(Some("Offline"), true);
        assert!(field.waiting_for_paste());
        field.update_submit_hold(Some("Offline"), false);
        assert!(!field.waiting_for_paste());
        let first = request(&ctx, &mut app);
        let second = request(&ctx, &mut app);
        app.observed_keyboard_inputs.cancel_native_paste_request(first);
        native_frame(&ctx, &mut app, vec![enter()]);
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
        assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
        assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, "keep");
        native_frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
        app.observed_keyboard_inputs.cancel_native_paste_request(second);
        app.observed_keyboard_inputs.native_paste_text(first, " stale".into());
        native_frame(&ctx, &mut app, vec![]);
        let field = &app.panel_render_caches.conversation_composers[&id];
        assert_eq!(field.draft.text, "keep");
        assert!(field.submit_error().is_none());
        native_frame(&ctx, &mut app, vec![enter()]);
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
        assert_eq!(
            take_writes(&writes),
            [b"\x1b[200~keep\x1b[201~".to_vec(), b"\r".to_vec()]
        );
    }

    #[test]
    fn fallback_text_edits_the_field_and_needs_a_fresh_enter() {
        for focused in [true, false] {
            let (_temp, ctx, mut app) = app_with_flag(true);
            let mut clock = TestClock::new(&ctx);
            let (id, writes) = blurred_draft(&ctx, &mut app);
            if focused {
                app.panel_render_caches
                    .conversation_composers
                    .get_mut(&id)
                    .unwrap()
                    .request_focus();
            }
            let token = request(&ctx, &mut app);
            app.observed_keyboard_inputs.native_paste_text(token, " map".into());
            native_frame(&ctx, &mut app, vec![enter()]);
            native_frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
            app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
            assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new(), "focused {focused}");
            let field = &app.panel_render_caches.conversation_composers[&id];
            assert_eq!(field.draft.text, "keep map");
            assert!(field.has_focus(&ctx));
            native_frame(&ctx, &mut app, vec![enter()]);
            app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
            assert_eq!(
                take_writes(&writes),
                [b"\x1b[200~keep map\x1b[201~".to_vec(), b"\r".to_vec()]
            );
        }
    }

    #[test]
    fn text_replaces_only_the_selection_and_keeps_staged_files() {
        use egui::text::{CCursor, CCursorRange};

        let (temp, ctx, mut app) = app_with_flag(true);
        let (id, writes) = blurred_draft(&ctx, &mut app);
        let file = temp.path().join("map.txt");
        std::fs::write(&file, "sample").unwrap();
        let token = request(&ctx, &mut app);
        app.observed_keyboard_inputs.native_paste(token, vec![file]);
        native_frame(&ctx, &mut app, vec![enter()]);
        native_frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
        wait_for_attachment_count(&ctx, &mut app, id, 1);
        let field = app.panel_render_caches.conversation_composers.get_mut(&id).unwrap();
        field.draft.text = "一 trail 三".into();
        field.request_focus();
        let token = request(&ctx, &mut app);
        let editor = ctx.memory(egui::Memory::focused).unwrap();
        let mut state = egui::TextEdit::load_state(&ctx, editor).unwrap();
        state
            .cursor
            .set_char_range(Some(CCursorRange::two(CCursor::new(2), CCursor::new(7))));
        state.store(&ctx, editor);
        app.observed_keyboard_inputs.native_paste_text(token, "二".into());
        native_frame(&ctx, &mut app, vec![]);
        let field = &app.panel_render_caches.conversation_composers[&id];
        assert_eq!(field.draft.text, "一 二 三");
        assert_eq!(field.draft.attachments.len(), 1);
        assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
    }

    #[test]
    fn a_late_file_or_text_cannot_follow_a_view_switch() {
        for back in [false, true] {
            let (temp, ctx, mut app) = app_with_flag(true);
            let (id, writes) = blurred_draft(&ctx, &mut app);
            let file = temp.path().join("map.txt");
            std::fs::write(&file, "sample").unwrap();
            let text = request(&ctx, &mut app);
            let attachment = app.observed_keyboard_inputs.native_paste_request(10).unwrap();
            app.toggle_focused_panel_conversation_view(&ctx);
            native_frame(&ctx, &mut app, vec![]);
            if back {
                app.toggle_focused_panel_conversation_view(&ctx);
                native_frame(&ctx, &mut app, vec![]);
            }
            app.observed_keyboard_inputs.native_paste_text(text, "change".into());
            app.observed_keyboard_inputs.native_paste(attachment, vec![file]);
            native_frame(&ctx, &mut app, vec![]);
            assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new(), "back {back}");
            let draft = &app.panel_render_caches.conversation_composers[&id].draft;
            assert_eq!(draft.text, "keep");
            assert_eq!(draft.attachments.len(), 0);
        }
    }

    #[test]
    fn a_terminal_reply_cannot_reach_the_hidden_terminal_after_returning_to_the_field() {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let (id, writes) = blurred_draft(&ctx, &mut app);
        app.toggle_focused_panel_conversation_view(&ctx);
        let token = request(&ctx, &mut app);
        app.toggle_focused_panel_conversation_view(&ctx);
        native_frame(&ctx, &mut app, vec![]);
        app.observed_keyboard_inputs.native_paste_text(token, "map".into());
        native_frame(&ctx, &mut app, vec![]);
        assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
        assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, "keep");
    }

    #[test]
    fn deliberate_terminal_paste_still_writes_once() {
        for switch_view in [true, false] {
            let (_temp, ctx, mut app) = app_with_flag(true);
            let (id, writes) = blurred_draft(&ctx, &mut app);
            if switch_view {
                app.toggle_focused_panel_conversation_view(&ctx);
            } else {
                let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::CTRL)]);
                let _ = frame(&ctx, &mut app, vec![key_release(Key::Escape, Modifiers::CTRL)]);
            }
            let token = request(&ctx, &mut app);
            app.observed_keyboard_inputs.native_paste_text(token, "map".into());
            native_frame(&ctx, &mut app, vec![]);
            assert_eq!(
                take_writes(&writes),
                [b"\x1b[200~map\x1b[201~".to_vec()],
                "terminal {switch_view}"
            );
            assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, "keep");
        }
    }
}
