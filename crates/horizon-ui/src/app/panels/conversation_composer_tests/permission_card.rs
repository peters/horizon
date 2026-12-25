use egui::{Event, Key, Modifiers, PointerButton};
use horizon_core::{ConversationTextSize, PanelAgentState, PanelKind, PanelView, active_permission};

use super::stop_recovery::{TestClock, feed_screen};
use super::{
    IDLE_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag, collect_texts, frame, key_release, take_writes,
    wait_for_conversation, wait_for_doc,
};

pub(super) const CLAUDE_CMD_PERMISSION: &[u8] = concat!(
    "\x1b[?2004h",
    "\u{276f} Clean build_dir.\r\n\r\n",
    "\u{25cf} Checking.\r\n\r\n",
    "────────────────────────────────────────────────────\r\n",
    " Bash command\r\n\r\n",
    "  rm -rf build_dir\r\n",
    "\x1b[2m  Remove stale build output\x1b[0m\r\n\r\n",
    " Do you want to proceed?\r\n",
    "\u{276f} 1. Yes\r\n",
    "  2. Yes, and don't ask again\r\n",
    "  3. No\r\n\r\n",
    "Esc to cancel\r\n",
)
.as_bytes();

const UNKNOWN_PERMISSION: &[u8] = concat!(
    "\x1b[?2004h",
    "\u{276f} Run the deploy script.\r\n\r\n",
    "\u{25cf} Waiting for approval.\r\n",
    "Proceed with deployment? [y/N]\r\n",
)
.as_bytes();

fn click_text(ctx: &egui::Context, app: &mut super::HorizonApp, needle: &str) {
    let out = frame(ctx, app, Vec::new());
    let texts = collect_texts(&out);
    let (_, rect) = texts
        .into_iter()
        .find(|(text, _)| text == needle)
        .unwrap_or_else(|| panic!("expected button text '{needle}' in frame"));
    let pos = rect.center();
    let _ = frame(
        ctx,
        app,
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    let _ = frame(
        ctx,
        app,
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );
}

fn send_key(ctx: &egui::Context, app: &mut super::HorizonApp, key: Key, modifiers: Modifiers) {
    let _ = frame(
        ctx,
        app,
        vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }],
    );
}

#[test]
fn permission_card_writes_option_bytes_blocks_non_option_keys_and_leaves_after_answer() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_CMD_PERMISSION,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let out = wait_for_doc(&ctx, &mut app, panel_id);
    assert!(
        active_permission(
            app.board
                .panel(panel_id)
                .expect("panel")
                .conversation()
                .current()
                .as_deref()
        )
        .is_some(),
        "permission prompt must be active"
    );
    let texts = collect_texts(&out);
    assert!(
        texts.iter().any(|(t, _)| t == "rm -rf build_dir"),
        "command text must be visible in permission card"
    );
    assert!(take_writes(&writes).is_empty());

    // Enter (empty), arrows, Tab, Space, text, and paste write nothing to PTY.
    for key in [
        Key::Enter,
        Key::ArrowUp,
        Key::ArrowDown,
        Key::ArrowLeft,
        Key::ArrowRight,
        Key::Tab,
        Key::Space,
    ] {
        send_key(&ctx, &mut app, key, Modifiers::NONE);
    }
    let _ = frame(&ctx, &mut app, vec![Event::Text("not allowed".to_owned())]);
    send_key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert!(
        take_writes(&writes).is_empty(),
        "blocked keys and text submit must write zero bytes while permission prompt is open"
    );

    // Even when composer focus is released (Ctrl+Escape), hidden terminal sync
    // must never forward Enter or other keys to the PTY while a permission
    // prompt card is visible in Conversation view.
    let ctrl_mods = Modifiers {
        ctrl: true,
        command: true,
        ..Modifiers::NONE
    };
    send_key(&ctx, &mut app, Key::Escape, ctrl_mods);
    send_key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert!(
        take_writes(&writes).is_empty(),
        "unfocused permission card in Conversation view must never leak Enter to the PTY"
    );

    // Click option 2 ("Yes, and don't ask again") -> writes exact rule bytes b"2".
    click_text(&ctx, &mut app, "Yes, and don't ask again");
    assert_eq!(take_writes(&writes), vec![b"2".to_vec()]);

    // After the agent clears the screen and returns to idle, the card leaves.
    let prev_rev = app.board.panel(panel_id).expect("panel").conversation().revision();
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(b"\x1b[2J\x1b[H");
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(IDLE_CLAUDE_TRANSCRIPT);
    let after = wait_for_conversation(
        &ctx,
        &mut app,
        panel_id,
        "conversation document after permission answer",
        |conv| conv.current().is_some() && conv.revision() > prev_rev,
    );
    assert!(
        active_permission(
            app.board
                .panel(panel_id)
                .expect("panel")
                .conversation()
                .current()
                .as_deref()
        )
        .is_none(),
        "answered permission prompt must leave the card"
    );
    let after_texts = collect_texts(&after);
    assert!(
        after_texts.iter().all(|(t, _)| t != "Do you want to proceed?"),
        "permission card title must disappear after answer"
    );
}

#[test]
fn unknown_permission_card_is_read_only_and_switches_to_terminal_on_click() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        UNKNOWN_PERMISSION,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let out = wait_for_doc(&ctx, &mut app, panel_id);
    let texts = collect_texts(&out);
    assert!(
        texts.iter().any(|(t, _)| t == "Open terminal view"),
        "unknown prompt card must offer Open terminal view"
    );

    // Digits, letters, Enter, arrows write nothing to PTY.
    for (key, txt) in [
        (Key::Num1, Some("1")),
        (Key::Y, Some("y")),
        (Key::Enter, None),
        (Key::ArrowDown, None),
        (Key::Tab, None),
    ] {
        let mut events = vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }];
        if let Some(s) = txt {
            events.push(Event::Text(s.to_owned()));
        }
        let _ = frame(&ctx, &mut app, events);
    }
    assert!(
        take_writes(&writes).is_empty(),
        "unknown prompt must write nothing for digits, letters, Enter, arrows, or Tab"
    );

    // Clicking Open terminal view switches the panel to Terminal view.
    click_text(&ctx, &mut app, "Open terminal view");
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(
        app.board.panel(panel_id).expect("panel").effective_view(true),
        PanelView::Terminal,
        "clicking Open terminal view must switch the panel to Terminal view"
    );
}

#[test]
fn permission_card_space_and_tab_do_not_break_option_key() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_CMD_PERMISSION,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    assert!(take_writes(&writes).is_empty());

    // Press Space (with its paired Text(" ") event) and Tab without clearing anything.
    let _ = frame(
        &ctx,
        &mut app,
        vec![
            Event::Key {
                key: Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            Event::Text(" ".to_owned()),
        ],
    );
    send_key(&ctx, &mut app, Key::Tab, Modifiers::NONE);
    assert!(
        take_writes(&writes).is_empty(),
        "Space and Tab must write zero bytes while permission prompt is open"
    );

    // Pressing '1' immediately afterwards must still answer option 1 (exact byte b"1").
    let _ = frame(
        &ctx,
        &mut app,
        vec![
            Event::Key {
                key: Key::Num1,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            Event::Text("1".to_owned()),
        ],
    );
    assert_eq!(
        take_writes(&writes),
        vec![b"1".to_vec()],
        "option key 1 after Space and Tab must write exact option bytes"
    );
}

/// An open card can leave the summary above it less than one line of text.
/// The row then stays empty and never shows a cut line.
#[test]
fn the_summary_above_an_open_card_is_whole_or_not_shown() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    ctx.set_fonts(crate::app::bootstrap::configure_fonts());
    let (id, _writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_CMD_PERMISSION,
        [40.0, 40.0],
        [520.0, 560.0],
    );
    let panel = app.board.panel_mut(id).expect("panel");
    let _ = panel.set_conversation_text_size(ConversationTextSize::from_percent(150));
    let _ = wait_for_doc(&ctx, &mut app, id);
    let (mut whole, mut hidden) = (0, 0);
    for step in 0_u8..80 {
        let height = 220.0 + 4.0 * f32::from(step);
        app.board.panel_mut(id).expect("panel").layout.size = [520.0, height];
        let _ = frame(&ctx, &mut app, Vec::new());
        let _ = frame(&ctx, &mut app, Vec::new());
        let output = frame(&ctx, &mut app, Vec::new());
        let strip = app.panel_render_caches.conversation_views[&id]
            .why_strip()
            .last_strip_screen_rect()
            .expect("summary row");
        let mut shown = false;
        for shape in &output.shapes {
            let egui::Shape::Text(text) = &shape.shape else {
                continue;
            };
            let ink = text.visual_bounding_rect();
            if text.galley.text().contains("Clean build_dir.") && strip.expand(1.0).contains(ink.center()) {
                shown = true;
                assert!(
                    shape.clip_rect.contains_rect(ink),
                    "height {height}: {ink:?} is cut by {:?}",
                    shape.clip_rect
                );
            }
        }
        if shown {
            whole += 1;
        } else {
            hidden += 1;
        }
    }
    assert!(whole > 0 && hidden > 0, "{whole} whole, {hidden} hidden");
}

/// The plan form of Claude Code 2.1.358. Digit 3 moves its cursor to row 3, which is a text field.
const CLAUDE_PLAN: &str = concat!(
    "\x1b[2J\x1b[H\x1b[?2004h● Let me plan.\r\n\r\n",
    "────────────────────────────────────────────────────────────\r\n",
    " Ready to code?\r\n Here is Claude's plan:\r\n\r\n",
    "╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌\r\n",
    " Survey\r\n\r\n 1. Visit pool 1.\r\n 2. Visit pool 2.\r\n",
    "╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌\r\n\r\n",
    "────────────────────────────────────────────────────────────\r\n",
    " Would you like to proceed?\r\n\r\n",
    " ❯ 1. Yes, and use auto mode\r\n",
    "   2. Yes, manually approve edits\r\n",
    "   3. Tell Claude what to change\r\n",
    "      shift+tab to approve with this feedback\r\n",
    " ctrl+g to edit in Vim · ~/.claude/plans/survey.md · esc to cancel",
);

fn view_after(screen: &str, choose: impl FnOnce(&egui::Context, &mut super::HorizonApp)) -> (PanelView, Vec<Vec<u8>>) {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        screen.as_bytes(),
        [40.0, 40.0],
        [760.0, 620.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, id);
    let _ = frame(&ctx, &mut app, Vec::new());
    choose(&ctx, &mut app);
    (
        app.board.panel(id).expect("panel").effective_view(true),
        take_writes(&writes),
    )
}

/// The conversation has no field for the change, so the terminal must get the text.
#[test]
fn a_plan_change_is_written_in_the_terminal_that_its_option_opens() {
    let (view, writes) = view_after(CLAUDE_PLAN, |ctx, app| {
        send_key(ctx, app, Key::Num3, Modifiers::NONE);
        let _ = frame(ctx, app, Vec::new());
        let _ = frame(ctx, app, vec![Event::Text("use fewer steps".to_owned())]);
        send_key(ctx, app, Key::Enter, Modifiers::NONE);
    });
    assert_eq!(view, PanelView::Terminal);
    assert_eq!(writes.concat(), b"3use fewer steps\r");

    let (view, writes) = view_after(CLAUDE_PLAN, |ctx, app| {
        click_text(ctx, app, "Tell Claude what to change");
    });
    assert_eq!((view, writes), (PanelView::Terminal, vec![b"3".to_vec()]));
}

/// A digit is text for the field while the cursor is in it, also when the text of the person hides its name.
#[test]
fn a_choice_with_the_cursor_in_the_plan_field_opens_the_terminal_without_a_key() {
    let in_field = CLAUDE_PLAN
        .replace("❯ 1. Yes", "  1. Yes")
        .replace("  3. Tell", "❯ 3. Tell");
    let with_text = in_field.replace("Tell Claude what to change", "use fewer steps");
    // A short terminal does not show the top of the form.
    let (_, below_the_top) = with_text
        .split_once(" 1. Visit pool 1.")
        .expect("the first step of the plan");
    let short = format!("\x1b[2J\x1b[H\x1b[?2004h{below_the_top}");
    for screen in [in_field, with_text, short] {
        for option in [Key::Num2, Key::Num3] {
            let (view, writes) = view_after(&screen, |ctx, app| send_key(ctx, app, option, Modifiers::NONE));
            assert_eq!((view, writes), (PanelView::Terminal, Vec::new()), "{screen}");
        }
    }
}

/// The digit of an option that the reader cannot name can mean text or an answer, so only the person can send it.
#[test]
fn a_last_plan_option_without_a_known_name_opens_the_terminal_without_a_key() {
    let unnamed = CLAUDE_PLAN
        .replace("Tell Claude what to change", "use fewer steps")
        .replace("      shift+tab to approve with this feedback\r\n", "");
    let (view, writes) = view_after(&unnamed, |ctx, app| send_key(ctx, app, Key::Num3, Modifiers::NONE));
    assert_eq!((view, writes), (PanelView::Terminal, Vec::new()));

    let (view, writes) = view_after(&unnamed, |ctx, app| send_key(ctx, app, Key::Num2, Modifiers::NONE));
    assert_eq!((view, writes), (PanelView::Conversation, vec![b"2".to_vec()]));
}

#[test]
fn the_other_options_of_a_plan_and_a_command_keep_the_conversation() {
    let (view, writes) = view_after(CLAUDE_PLAN, |ctx, app| send_key(ctx, app, Key::Num2, Modifiers::NONE));
    assert_eq!((view, writes), (PanelView::Conversation, vec![b"2".to_vec()]));

    let command = String::from_utf8_lossy(CLAUDE_CMD_PERMISSION).replace("3. No", "3. Tell Claude what to change");
    let (view, writes) = view_after(&command, |ctx, app| send_key(ctx, app, Key::Num3, Modifiers::NONE));
    assert_eq!((view, writes), (PanelView::Conversation, vec![b"3".to_vec()]));
}

/// The person can leave the terminal without a change, so the card stays open for another choice.
#[test]
fn a_choice_that_opens_the_terminal_does_not_answer_the_card() {
    let in_field = CLAUDE_PLAN
        .replace("❯ 1. Yes", "  1. Yes")
        .replace("  3. Tell", "❯ 3. Tell");
    for (screen, keys) in [(CLAUDE_PLAN, "32"), (in_field.as_str(), "")] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let _clock = TestClock::new(&ctx);
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            screen.as_bytes(),
            [40.0, 40.0],
            [760.0, 620.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, id);
        let _ = frame(&ctx, &mut app, Vec::new());
        for option in [Key::Num3, Key::Num2] {
            send_key(&ctx, &mut app, option, Modifiers::NONE);
            if option == Key::Num3 || keys.is_empty() {
                let panel = app.board.panel_mut(id).expect("panel");
                assert_eq!(panel.effective_view(true), PanelView::Terminal, "{option:?}");
                panel.set_view(PanelView::Conversation);
                app.sync_composer_focus_for_view(&ctx, id, PanelView::Conversation);
                let painted = collect_texts(&frame(&ctx, &mut app, Vec::new()));
                assert!(!painted.iter().any(|(text, _)| text == "Sent"), "nothing was answered");
            }
        }
        assert_eq!(take_writes(&writes).concat(), keys.as_bytes(), "{screen}");
    }
}

/// The agent cleared its screen, so its old menu is only in the scrollback. The card can still show it.
#[test]
fn a_menu_that_left_the_live_screen_gets_no_key_until_it_returns() {
    let clear = format!("\x1b[0m{}\x1b[H", "\r\n".repeat(200));
    // Without the scrollback, only the card has the text of the option.
    let painted_again = [b"\x1b[3J", CLAUDE_CMD_PERMISSION].concat();
    for by_key in [false, true] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let (panel_id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            CLAUDE_CMD_PERMISSION,
            [40.0, 40.0],
            [760.0, 560.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, panel_id);
        for (rows, is_above) in [(clear.as_bytes(), true), (&painted_again, false)] {
            feed_screen(&app, panel_id, rows);
            let _ = wait_for_conversation(&ctx, &mut app, panel_id, "the new screen", |conversation| {
                conversation
                    .screen_read()
                    .is_some_and(|read| read.menu_is_above_screen == is_above)
            });
            // A delayed key of an answer uses this state.
            let state = app.live_panel_agent_state(panel_id, std::time::Instant::now());
            assert_eq!(state == Some(PanelAgentState::OverlayOpen), is_above, "{state:?}");
            if by_key {
                send_key(&ctx, &mut app, Key::Num2, Modifiers::NONE);
                let _ = frame(&ctx, &mut app, vec![key_release(Key::Num2, Modifiers::NONE)]);
            } else {
                click_text(&ctx, &mut app, "Yes, and don't ask again");
            }
            let expected: &[u8] = if is_above { b"" } else { b"2" };
            assert_eq!(take_writes(&writes).concat(), expected, "by key: {by_key}");
            // The next click is not the second half of a double click.
            for _ in 0..60 {
                let _ = frame(&ctx, &mut app, Vec::new());
            }
        }
    }
}
