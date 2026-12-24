use egui::{Event, Key, Modifiers, PointerButton};
use horizon_core::{ConversationTextSize, PanelKind, PanelView, active_permission};

use super::{
    IDLE_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag, collect_texts, frame, take_writes,
    wait_for_conversation, wait_for_doc,
};

pub(super) const CLAUDE_CMD_PERMISSION: &[u8] = concat!(
    "\x1b[?2004h",
    "\u{276f} Clean build_dir.\r\n\r\n",
    "\u{25cf} Checking.\r\n\r\n",
    "────────────────────────────────────────────────────\r\n",
    "Bash command\r\n\r\n",
    "  rm -rf build_dir\r\n",
    "\x1b[2m  Remove stale build output\x1b[0m\r\n\r\n",
    "Do you want to proceed?\r\n",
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
