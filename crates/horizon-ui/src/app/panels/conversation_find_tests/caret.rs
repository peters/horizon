//! Navigation belongs to either the search field or the list on each frame.

use egui::{Event, Key, Modifiers, TextEdit, os::OperatingSystem};

use super::{
    FindBarIds, key_press, linux_ctrl, multi_block_transcript, settle_find_worker, setup_find_app, step_frame,
    take_writes,
};

fn verify_jump(os: OperatingSystem, key: Key, select: bool) {
    let replay = multi_block_transcript();
    let (_temp, ctx, mut app, id, writes, mut clock) = setup_find_app(&replay, [760.0, 320.0]);
    ctx.set_os(os);
    let command = if os == OperatingSystem::Mac {
        Modifiers::MAC_CMD | Modifiers::COMMAND
    } else {
        linux_ctrl()
    };
    app.template_config.features.conversation_why_strip = false;
    let field = FindBarIds::for_panel(id.0).field;
    let selection = || {
        TextEdit::load_state(&ctx, field)
            .and_then(|state| state.cursor.char_range())
            .map(|range| (usize::from(range.primary.index), usize::from(range.secondary.index)))
    };
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, command)]);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("hash".into())]);
    settle_find_worker(&ctx, &mut app, &mut clock);
    for _ in 0..5 {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    app.panel_render_caches
        .conversation_views
        .get_mut(&id)
        .expect("view")
        .set_scroll_offset_y(400.0);
    for _ in 0..4 {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    let top = app.panel_render_caches.conversation_views[&id].scroll_offset_y();
    assert!(!app.panel_render_caches.conversation_views[&id].is_following_tail());
    for (plain, expected) in [(Key::Home, 0), (Key::End, 4)] {
        let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(plain, Modifiers::NONE)]);
        assert_eq!(selection(), Some((expected, expected)));
        let view = &app.panel_render_caches.conversation_views[&id];
        assert!((view.scroll_offset_y() - top).abs() < 0.5);
        assert!(!view.is_scroll_animating());
    }
    let mut press = |key, modifiers| {
        let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(key, modifiers)]);
    };
    if key == Key::End {
        press(Key::Home, if select { Modifiers::SHIFT } else { Modifiers::NONE });
    } else if select {
        press(Key::Home, Modifiers::NONE);
        press(Key::End, Modifiers::SHIFT);
    }
    let before = selection().expect("caret");
    assert_eq!(before.0, if key == Key::End { 0 } else { 4 });
    assert_eq!(before.0 != before.1, select);
    press(key, command);
    for _ in 0..24 {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    let view = &app.panel_render_caches.conversation_views[&id];
    if key == Key::End {
        assert!(view.is_following_tail());
    } else {
        assert!(view.scroll_offset_y() < 0.5);
        assert!(!view.is_following_tail());
    }
    assert!(app.panel_render_caches.conversation_finds[&id].field_has_focus(&ctx, id));
    assert_eq!(app.panel_render_caches.conversation_finds[&id].query(), "hash");
    assert_eq!(take_writes(&writes), b"");
    assert_eq!(selection(), Some(before), "{os:?} {key:?} selection={select}");
}

#[test]
fn ctrl_end_moves_the_list_and_keeps_the_find_caret() {
    verify_jump(OperatingSystem::Nix, Key::End, false);
}

#[test]
fn ctrl_home_moves_the_list_and_keeps_the_find_caret() {
    verify_jump(OperatingSystem::Nix, Key::Home, false);
}

#[test]
fn cmd_end_moves_the_list_and_keeps_the_find_caret() {
    verify_jump(OperatingSystem::Mac, Key::End, false);
}

#[test]
fn cmd_home_moves_the_list_and_keeps_the_find_caret() {
    verify_jump(OperatingSystem::Mac, Key::Home, false);
}

#[test]
fn selection_in_either_direction_survives_a_jump() {
    for os in [OperatingSystem::Nix, OperatingSystem::Mac] {
        for key in [Key::Home, Key::End] {
            verify_jump(os, key, true);
        }
    }
}

#[test]
fn text_and_plain_navigation_in_the_same_frame_still_apply_in_order() {
    let (_temp, ctx, mut app, id, writes, mut clock) = setup_find_app(&multi_block_transcript(), [760.0, 320.0]);
    ctx.set_os(OperatingSystem::Nix);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("hash".into())]);
    settle_find_worker(&ctx, &mut app, &mut clock);
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![
            key_press(Key::Home, Modifiers::NONE),
            key_press(Key::End, linux_ctrl()),
            Event::Text("X".into()),
            key_press(Key::End, Modifiers::NONE),
            Event::Text("Y".into()),
        ],
    );
    assert_eq!(app.panel_render_caches.conversation_finds[&id].query(), "XhashY");
    assert_eq!(take_writes(&writes), b"");
}
