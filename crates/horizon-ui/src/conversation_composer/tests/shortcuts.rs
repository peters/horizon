use std::sync::Arc;

use egui::{Color32, ColorImage, Event, ImeEvent, Key, Modifiers, RawInput, os::OperatingSystem};
use horizon_conversation::{ComposerAction, ForwardedKey, ImageAttachmentData};

use super::{
    ComposerProps, ComposerWidgetState, copied_texts, key_event, key_release, run_frame, run_frame_with_commands,
    run_frame_with_sibling_buttons,
};

#[test]
fn enter_submits_and_shift_enter_inserts_newline_through_widget() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let props = ComposerProps::new("panel-1");

    // Frame 1 claims focus.
    let first = run_frame(&ctx, RawInput::default(), &mut state, &props);
    assert!(first.has_focus);

    // Type text like a real user so the cursor sits at the end.
    let typed = RawInput {
        events: vec![Event::Text("Line one".to_owned())],
        ..RawInput::default()
    };
    let _ = run_frame(&ctx, typed, &mut state, &props);
    assert_eq!(state.draft.text, "Line one");

    let shift_enter = RawInput {
        events: vec![key_event(Key::Enter, Modifiers::SHIFT)],
        ..RawInput::default()
    };
    let after_newline = run_frame(&ctx, shift_enter, &mut state, &props);
    assert_eq!(after_newline.actions, vec![ComposerAction::InsertNewline]);
    assert_eq!(state.draft.text, "Line one\n");

    let enter = RawInput {
        events: vec![key_event(Key::Enter, Modifiers::NONE)],
        ..RawInput::default()
    };
    let after_submit = run_frame(&ctx, enter, &mut state, &props);
    assert_eq!(
        after_submit.actions,
        vec![ComposerAction::Submit {
            text: "Line one\n".to_owned(),
            attachments: vec![],
        }]
    );
    assert!(state.draft.is_empty());
}

#[test]
fn empty_field_forwards_esc_shift_tab_and_ctrl_c_and_non_empty_does_not() {
    let ctx = egui::Context::default();
    ctx.set_os(OperatingSystem::Nix);
    let mut state = ComposerWidgetState::new();
    let props = ComposerProps::new("panel-2");
    let linux_ctrl = Modifiers::CTRL | Modifiers::COMMAND;

    // Frame 1 claims focus; frame 2 arms egui's focus-lock filter (`had_focus_last_frame == true`).
    // Sibling focusable buttons surround the composer to verify focus traversal cannot steal keys.
    let _ = run_frame_with_sibling_buttons(&ctx, RawInput::default(), &mut state, &props);
    let (armed, _) = run_frame_with_sibling_buttons(&ctx, RawInput::default(), &mut state, &props);
    assert!(armed.has_focus);

    let (esc, _) = run_frame_with_sibling_buttons(
        &ctx,
        RawInput {
            events: vec![
                key_event(Key::Escape, Modifiers::NONE),
                key_release(Key::Escape, Modifiers::NONE),
            ],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert_eq!(esc.actions, vec![ComposerAction::ForwardKey(ForwardedKey::Esc)]);
    assert!(esc.has_focus, "Esc must not surrender focus when composer is active");

    let (shift_tab, _) = run_frame_with_sibling_buttons(
        &ctx,
        RawInput {
            events: vec![
                key_event(Key::Tab, Modifiers::SHIFT),
                key_release(Key::Tab, Modifiers::SHIFT),
            ],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert_eq!(
        shift_tab.actions,
        vec![ComposerAction::ForwardKey(ForwardedKey::ShiftTab)]
    );
    assert!(
        shift_tab.has_focus,
        "Shift+Tab focus traversal must not steal focus from the composer"
    );

    // On Linux, egui-winit turns Ctrl+C into Event::Copy + released Key::C (no pressed Key::C),
    // and Ctrl may already be released by the end of the frame (ModifiersChanged(NONE)).
    let (ctrl_c_quick, cmds) = run_frame_with_sibling_buttons(
        &ctx,
        RawInput {
            events: vec![
                Event::Copy,
                key_release(Key::C, linux_ctrl),
                Event::ModifiersChanged(Modifiers::NONE),
            ],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert_eq!(
        ctrl_c_quick.actions,
        vec![ComposerAction::ForwardKey(ForwardedKey::CtrlC)]
    );
    assert!(copied_texts(&cmds).is_empty());

    // Also works when Ctrl was pressed via ModifiersChanged and stays held across Event::Copy.
    let (ctrl_c_held, cmds) = run_frame_with_sibling_buttons(
        &ctx,
        RawInput {
            events: vec![Event::ModifiersChanged(linux_ctrl), Event::Copy],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert_eq!(
        ctrl_c_held.actions,
        vec![ComposerAction::ForwardKey(ForwardedKey::CtrlC)]
    );
    assert!(copied_texts(&cmds).is_empty());
}

#[test]
fn non_empty_field_keeps_esc_local_and_linux_ctrl_c_copies_selection() {
    let ctx = egui::Context::default();
    ctx.set_os(OperatingSystem::Nix);
    let mut state = ComposerWidgetState::new();
    let props = ComposerProps::new("panel-2-non-empty");
    let linux_ctrl = Modifiers::CTRL | Modifiers::COMMAND;

    let _ = run_frame_with_sibling_buttons(&ctx, RawInput::default(), &mut state, &props);
    let _ = run_frame_with_sibling_buttons(&ctx, RawInput::default(), &mut state, &props);

    // With text in the field, Esc and Ctrl+C must not forward; Ctrl+C with a selection copies.
    let _ = run_frame_with_sibling_buttons(
        &ctx,
        RawInput {
            events: vec![Event::Text("typing".to_owned())],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert_eq!(state.draft.text, "typing");

    let (non_empty_esc, _) = run_frame_with_sibling_buttons(
        &ctx,
        RawInput {
            events: vec![
                key_event(Key::Escape, Modifiers::NONE),
                key_release(Key::Escape, Modifiers::NONE),
            ],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert!(non_empty_esc.actions.is_empty());
    assert!(non_empty_esc.has_focus);

    let (non_empty_ctrl_c, cmds) = run_frame_with_sibling_buttons(
        &ctx,
        RawInput {
            events: vec![Event::Copy, key_release(Key::C, linux_ctrl)],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert!(non_empty_ctrl_c.actions.is_empty());
    assert!(copied_texts(&cmds).is_empty(), "no selection means nothing to copy");

    // Select all via Ctrl+A, then Ctrl+C (Event::Copy) must copy and not forward CtrlC.
    let _ = run_frame_with_sibling_buttons(
        &ctx,
        RawInput {
            events: vec![
                Event::ModifiersChanged(linux_ctrl),
                key_event(Key::A, linux_ctrl),
                key_release(Key::A, linux_ctrl),
                Event::ModifiersChanged(Modifiers::NONE),
            ],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    let (copy_selected, cmds) = run_frame_with_sibling_buttons(
        &ctx,
        RawInput {
            events: vec![Event::Copy, key_release(Key::C, linux_ctrl)],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert!(copy_selected.actions.is_empty());
    assert_eq!(copied_texts(&cmds), vec!["typing"]);
}

#[test]
fn macos_ctrl_c_interrupts_empty_field_while_cmd_c_always_copies() {
    let ctx = egui::Context::default();
    ctx.set_os(OperatingSystem::Mac);
    let mut state = ComposerWidgetState::new();
    let props = ComposerProps::new("panel-mac");
    let mac_cmd = Modifiers::MAC_CMD | Modifiers::COMMAND;

    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);

    // On macOS, Cmd+C produces Event::Copy and must never emit ForwardKey(CtrlC), even when empty.
    let (cmd_c_empty, cmds) = run_frame_with_commands(
        &ctx,
        RawInput {
            events: vec![
                Event::ModifiersChanged(mac_cmd),
                Event::Copy,
                key_release(Key::C, mac_cmd),
                Event::ModifiersChanged(Modifiers::NONE),
            ],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert!(cmd_c_empty.actions.is_empty());
    assert!(copied_texts(&cmds).is_empty());

    // On macOS, Ctrl+C arrives as a plain pressed Key::C with Modifiers::CTRL (not Event::Copy).
    let (ctrl_c_empty, _) = run_frame_with_commands(
        &ctx,
        RawInput {
            events: vec![
                Event::ModifiersChanged(Modifiers::CTRL),
                key_event(Key::C, Modifiers::CTRL),
                key_release(Key::C, Modifiers::CTRL),
                Event::ModifiersChanged(Modifiers::NONE),
            ],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert_eq!(
        ctrl_c_empty.actions,
        vec![ComposerAction::ForwardKey(ForwardedKey::CtrlC)]
    );

    // Non-empty draft: Cmd+A selects all, Cmd+C copies, Ctrl+C does not forward.
    let _ = run_frame(
        &ctx,
        RawInput {
            events: vec![Event::Text("mac draft".to_owned())],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    let _ = run_frame(
        &ctx,
        RawInput {
            events: vec![
                Event::ModifiersChanged(mac_cmd),
                key_event(Key::A, mac_cmd),
                key_release(Key::A, mac_cmd),
                Event::ModifiersChanged(Modifiers::NONE),
            ],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    let (cmd_c_selected, cmds) = run_frame_with_commands(
        &ctx,
        RawInput {
            events: vec![Event::Copy, key_release(Key::C, mac_cmd)],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert!(cmd_c_selected.actions.is_empty());
    assert_eq!(copied_texts(&cmds), vec!["mac draft"]);

    let (ctrl_c_non_empty, _) = run_frame_with_commands(
        &ctx,
        RawInput {
            events: vec![
                Event::ModifiersChanged(Modifiers::CTRL),
                key_event(Key::C, Modifiers::CTRL),
                key_release(Key::C, Modifiers::CTRL),
                Event::ModifiersChanged(Modifiers::NONE),
            ],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert!(ctrl_c_non_empty.actions.is_empty());
}

fn send_key_in_siblings(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    key: Key,
    modifiers: Modifiers,
) -> super::ComposerOutput {
    let mut events = Vec::new();
    if modifiers.any() {
        events.push(Event::ModifiersChanged(modifiers));
    }
    events.push(key_event(key, modifiers));
    events.push(key_release(key, modifiers));
    if modifiers.any() {
        events.push(Event::ModifiersChanged(Modifiers::NONE));
    }
    run_frame_with_sibling_buttons(
        ctx,
        RawInput {
            events,
            ..RawInput::default()
        },
        state,
        props,
    )
    .0
}

#[test]
fn shortcuts_ctrl_enter_history_and_arrows_match_platform_events() {
    let ctx = egui::Context::default();
    ctx.set_os(OperatingSystem::Nix);
    let mut state = ComposerWidgetState::new();
    let props = ComposerProps::new("panel-shortcuts");
    let linux_ctrl = Modifiers::CTRL | Modifiers::COMMAND;

    let _ = run_frame_with_sibling_buttons(&ctx, RawInput::default(), &mut state, &props);
    let _ = run_frame_with_sibling_buttons(&ctx, RawInput::default(), &mut state, &props);

    // Submit two prompts to populate history.
    for text in ["first prompt", "second prompt"] {
        let _ = run_frame_with_sibling_buttons(
            &ctx,
            RawInput {
                events: vec![Event::Text(text.to_owned())],
                ..RawInput::default()
            },
            &mut state,
            &props,
        );
        let submitted = send_key_in_siblings(&ctx, &mut state, &props, Key::Enter, Modifiers::NONE);
        assert_eq!(
            submitted.actions,
            vec![ComposerAction::Submit {
                text: text.to_owned(),
                attachments: vec![],
            }]
        );
    }

    // Type draft, then verify Ctrl+Enter is a no-op (does not submit or insert a newline).
    let _ = run_frame_with_sibling_buttons(
        &ctx,
        RawInput {
            events: vec![Event::Text("in progress".to_owned())],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    let ctrl_enter = send_key_in_siblings(&ctx, &mut state, &props, Key::Enter, linux_ctrl);
    assert!(ctrl_enter.actions.is_empty());
    assert_eq!(state.draft.text, "in progress");

    // Left/Right arrows must move cursor inside the field without losing focus to sibling buttons.
    let arrow_left = send_key_in_siblings(&ctx, &mut state, &props, Key::ArrowLeft, Modifiers::NONE);
    assert!(arrow_left.has_focus);

    // History Up/Down navigates prompts and restores the stashed draft.
    let up1 = send_key_in_siblings(&ctx, &mut state, &props, Key::ArrowUp, Modifiers::NONE);
    assert_eq!(up1.actions, vec![ComposerAction::HistoryPrev]);
    assert_eq!(state.draft.text, "second prompt");

    let up2 = send_key_in_siblings(&ctx, &mut state, &props, Key::ArrowUp, Modifiers::NONE);
    assert_eq!(up2.actions, vec![ComposerAction::HistoryPrev]);
    assert_eq!(state.draft.text, "first prompt");

    let down1 = send_key_in_siblings(&ctx, &mut state, &props, Key::ArrowDown, Modifiers::NONE);
    assert_eq!(down1.actions, vec![ComposerAction::HistoryNext]);
    assert_eq!(state.draft.text, "second prompt");

    let down2 = send_key_in_siblings(&ctx, &mut state, &props, Key::ArrowDown, Modifiers::NONE);
    assert_eq!(down2.actions, vec![ComposerAction::HistoryNext]);
    assert_eq!(state.draft.text, "in progress");
}

#[test]
fn select_all_cut_paste_text_and_paste_image_match_platform_events() {
    let ctx = egui::Context::default();
    ctx.set_os(OperatingSystem::Nix);
    let mut state = ComposerWidgetState::new();
    let props = ComposerProps::new("panel-clipboard");
    let linux_ctrl = Modifiers::CTRL | Modifiers::COMMAND;

    let _ = run_frame_with_sibling_buttons(&ctx, RawInput::default(), &mut state, &props);
    let _ = run_frame_with_sibling_buttons(&ctx, RawInput::default(), &mut state, &props);
    let _ = run_frame_with_sibling_buttons(
        &ctx,
        RawInput {
            events: vec![Event::Text("in progress".to_owned())],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );

    // Select All (Ctrl+A) + Cut (Event::Cut + released Key::X) copies and clears the draft.
    let _ = run_frame_with_sibling_buttons(
        &ctx,
        RawInput {
            events: vec![
                Event::ModifiersChanged(linux_ctrl),
                key_event(Key::A, linux_ctrl),
                key_release(Key::A, linux_ctrl),
                Event::ModifiersChanged(Modifiers::NONE),
            ],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    let (after_cut, cmds) = run_frame_with_sibling_buttons(
        &ctx,
        RawInput {
            events: vec![Event::Cut, key_release(Key::X, linux_ctrl)],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert!(after_cut.actions.is_empty());
    assert_eq!(copied_texts(&cmds), vec!["in progress"]);
    assert!(state.draft.text.is_empty());

    // Text paste (Event::Paste + released Key::V) inserts into the draft.
    let _ = run_frame_with_sibling_buttons(
        &ctx,
        RawInput {
            events: vec![Event::Paste("pasted text".to_owned()), key_release(Key::V, linux_ctrl)],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert_eq!(state.draft.text, "pasted text");

    // Image paste (Event::PasteImage + released Key::V) emits AttachImage(Rgba) without file I/O.
    let image = Arc::new(ColorImage::new(
        [2, 1],
        vec![
            Color32::from_rgba_unmultiplied(10, 20, 30, 255),
            Color32::from_rgba_unmultiplied(40, 50, 60, 255),
        ],
    ));
    let (after_img_paste, _) = run_frame_with_sibling_buttons(
        &ctx,
        RawInput {
            events: vec![Event::PasteImage(image), key_release(Key::V, linux_ctrl)],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert_eq!(
        after_img_paste.actions,
        vec![ComposerAction::AttachImage(ImageAttachmentData::Rgba {
            width: 2,
            height: 1,
            pixels: vec![10, 20, 30, 255, 40, 50, 60, 255],
        })]
    );
}

#[test]
fn ime_preedit_blocks_submit_through_widget() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let props = ComposerProps::new("panel-ime");
    // Frame 1 claims focus; frame 2 arms egui's focus-lock filter (`had_focus_last_frame == true`).
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);

    state.draft.set_text("kanji").expect("valid");
    let ime_enter = RawInput {
        events: vec![
            Event::Ime(ImeEvent::Preedit {
                text: "かんじ".to_owned(),
                active_range_chars: None,
            }),
            key_event(Key::Enter, Modifiers::NONE),
        ],
        ..RawInput::default()
    };
    let out = run_frame(&ctx, ime_enter, &mut state, &props);
    assert!(out.actions.is_empty());
    assert!(state.draft.text.contains("kanji"));
}
