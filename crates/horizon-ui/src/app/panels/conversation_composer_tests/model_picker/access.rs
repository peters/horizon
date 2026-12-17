//! Use the agent's own terminal without sending any input from the picker.

use egui::{Event, Key, Modifiers};
use horizon_core::{PanelKind, PanelView};

use super::super::{
    add_capturing_panel, app_with_flag, click_at, find_text_rect, frame, key_press, key_release, take_writes,
    wait_for_doc,
};
use super::catalog_for;

const DRAFT: &str = "Keep this draft.\nCheck the tide first.";

fn screen(kind: PanelKind) -> String {
    let rule = "─".repeat(80);
    if kind == PanelKind::Codex {
        return format!(
            "\x1b[?2004h\x1b[1;2m› \x1b[0mCheck the tide.\r\n\r\n• High tide.\r\n\r\n{rule}\r\n› \r\n{rule}\r\n  ? for shortcuts"
        );
    }
    let border = format!("\x1b[38;2;136;136;136m{rule}\x1b[0m");
    let hint = "\x1b[38;2;153;153;153m";
    format!(
        "\x1b[?2004h❯ Read.\r\n\r\n⏺ High tide.\r\n\r\n{border}\r\n{hint}❯\u{a0}\x1b[0;7m \x1b[0m\r\n{border}\r\n  \x1b[38;2;255;193;7m⏵⏵ auto mode on{hint} (shift+tab to cycle)\x1b[0m"
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Exit {
    Click,
    Enter,
    LostCatalog,
}

fn access_page(kind: PanelKind, width: f32, exit: Exit) {
    let (_temp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    app.sync.test_agent_catalogs = vec![catalog_for(kind)];
    let (id, writes) = add_capturing_panel(&mut app, kind, screen(kind).as_bytes(), [20.0, 20.0], [width, 620.0]);
    let _ = wait_for_doc(&ctx, &mut app, id);
    app.panel_render_caches
        .conversation_composers
        .get_mut(&id)
        .expect("composer")
        .draft
        .set_text(DRAFT)
        .expect("set draft");
    let _ = frame(&ctx, &mut app, Vec::new());
    let _ = take_writes(&writes);
    let chip = app.panel_render_caches.conversation_composers[&id]
        .last_model_chip_screen_rect()
        .expect("model chip");
    let _ = click_at(&ctx, &mut app, chip.center());
    let _ = frame(&ctx, &mut app, Vec::new());
    let root = frame(&ctx, &mut app, Vec::new());
    let access = find_text_rect(&root, "Agent access").expect("access link");
    if exit == Exit::Click {
        let _ = click_at(&ctx, &mut app, access.center());
    } else {
        for key in [Key::ArrowUp, Key::ArrowRight] {
            let _ = frame(&ctx, &mut app, vec![key_press(key, Modifiers::NONE)]);
        }
    }
    let _ = frame(&ctx, &mut app, Vec::new());
    let page = frame(&ctx, &mut app, Vec::new());
    assert!(find_text_rect(&page, "Access unknown").is_some());
    if kind == PanelKind::Claude {
        assert!(find_text_rect(&page, "Terminal shows Auto").is_some());
        assert!(find_text_rect(&page, "Shift+Tab").is_some());
    } else {
        assert!(find_text_rect(&page, "/permissions").is_some());
        assert!(find_text_rect(&page, "Terminal shows").is_none());
    }
    let open = find_text_rect(&page, "Open Terminal").expect("terminal link");
    assert_eq!(
        app.board.panel(id).expect("panel").effective_view(true),
        PanelView::Conversation
    );
    if exit == Exit::LostCatalog {
        app.sync.test_agent_catalogs.clear();
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let composer = &app.panel_render_caches.conversation_composers[&id];
        assert!(!composer.model_picker_open());
        assert_eq!(composer.draft.text, DRAFT);
        assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
        assert_eq!(
            app.board.panel(id).expect("panel").effective_view(true),
            PanelView::Conversation
        );
        return;
    }
    if exit == Exit::Enter {
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
        let mut held = key_press(Key::Enter, Modifiers::NONE);
        if let Event::Key { repeat, .. } = &mut held {
            *repeat = true;
        }
        let _ = frame(&ctx, &mut app, vec![held]);
        assert!(app.panel_render_caches.conversation_composers[&id].model_picker_open());
        let _ = frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
    } else {
        let _ = click_at(&ctx, &mut app, open.center());
    }
    let terminal = frame(&ctx, &mut app, Vec::new());
    assert_eq!(
        app.board.panel(id).expect("panel").effective_view(true),
        PanelView::Terminal
    );
    assert!(!app.panel_render_caches.conversation_composers[&id].model_picker_open());
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
    let back = find_text_rect(&terminal, "Conversation").expect("return tab");
    let _ = click_at(&ctx, &mut app, back.center());
    for _ in 0..3 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    assert_eq!(
        app.board.panel(id).expect("panel").effective_view(true),
        PanelView::Conversation
    );
    let composer = &app.panel_render_caches.conversation_composers[&id];
    assert!(composer.has_focus(&ctx));
    assert_eq!(composer.draft.text, DRAFT);
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
}

#[test]
fn the_access_page_opens_the_terminal_and_returns_to_the_same_draft_without_a_write() {
    for kind in [PanelKind::Claude, PanelKind::Codex] {
        for width in [340.0, 820.0] {
            for exit in [Exit::Click, Exit::Enter] {
                access_page(kind, width, exit);
            }
        }
    }
}

#[test]
fn the_access_page_never_sends_enter_to_the_panel_when_the_catalog_disappears() {
    access_page(PanelKind::Claude, 820.0, Exit::LostCatalog);
}
