//! Deterministic full-window `HorizonApp` test matrix for Conversation view
//! keyboard navigation (`PageUp`, `PageDown`, `Home`, `End`, and `Ctrl`
//! variants), single-owner routing, PTY byte isolation, `jump_to_history_top`,
//! Terminal view preservation, `StopGuard` Escape preservation, and zero idle
//! repaints.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use egui::text::{CCursor, CCursorRange};
use egui::{Event, Key, Modifiers, TextEdit};
use horizon_core::sync::{SyncAgentModelCatalog, SyncAgentModelOption, SyncPanelKind};
use horizon_core::{Panel, PanelContent, PanelId, PanelKind, PanelView, Terminal, active_permission, active_question};

use super::focus_height::{assert_idle_steps_quiet, quiet_conversation_app, run_idle_step, wait_for_panels_settled};
use super::stop_recovery::TestClock;
use super::{
    CapturedWrites, HorizonApp, QUESTION_SINGLE_FIXTURE, add_capturing_panel, app_with_flag, frame, key_press,
    key_release, take_writes, wait_for_conversation, wait_for_doc,
};
use crate::conversation_composer::composer_text_edit_id;
use crate::conversation_view::style::ConversationMetrics;
use crate::conversation_view::{ConversationView, jump_to_history_top};
use crate::search_overlay::SearchOverlay;
use crate::theme::ResolvedTheme;

const EIGHT_NAV_KEYS: [(Key, Modifiers, &str); 8] = [
    (Key::PageUp, Modifiers::NONE, "PageUp"),
    (Key::PageDown, Modifiers::NONE, "PageDown"),
    (Key::Home, Modifiers::NONE, "Home"),
    (Key::End, Modifiers::NONE, "End"),
    (Key::PageUp, Modifiers::CTRL, "Ctrl+PageUp"),
    (Key::PageDown, Modifiers::CTRL, "Ctrl+PageDown"),
    (Key::Home, Modifiers::CTRL, "Ctrl+Home"),
    (Key::End, Modifiers::CTRL, "Ctrl+End"),
];

const CLAUDE_PERMISSION_SUFFIX: &str = "\
────────────────────────────────────────────────────\r\n\
Bash command\r\n\r\n\
  rm -rf build_dir\r\n\
\x1b[2m  Remove stale build output\x1b[0m\r\n\r\n\
Do you want to proceed?\r\n\
❯ 1. Yes\r\n\
  2. Yes, and don't ask again\r\n\
  3. No\r\n\r\n\
Esc to cancel\r\n";

fn scrollable_transcript(turns: usize) -> Vec<u8> {
    let mut out = String::from("\x1b[?2004h");
    for turn in 1..=turns {
        let _ = write!(
            out,
            "❯ Inspect tide-pool buoy {turn:03} reading.\r\n\r\n\
             ⏺ Buoy {turn:03} telemetry is nominal across both transducers and all logs agree.\r\n\r\n"
        );
    }
    out.push_str(
        "────────────────────────────────────────────────────\r\n\
         ❯ \r\n\
         ────────────────────────────────────────────────────\r\n",
    );
    out.into_bytes()
}

fn scrollable_permission_transcript() -> Vec<u8> {
    let mut out = String::from("\x1b[?2004h");
    for turn in 1..=45 {
        let _ = write!(
            out,
            "❯ Check tide-pool sensor {turn:02}.\r\n\r\n\
             ⏺ Sensor {turn:02} telemetry is nominal across all channels.\r\n\r\n"
        );
    }
    out.push_str(CLAUDE_PERMISSION_SUFFIX);
    out.into_bytes()
}

fn scrollable_question_transcript() -> Vec<u8> {
    let mut out = String::from("\x1b[?2004h");
    for turn in 1..=45 {
        let _ = write!(
            out,
            "❯ Check tide-pool gauge {turn:02}.\r\n\r\n\
             ⏺ Gauge {turn:02} calibration matches the harbour table.\r\n\r\n"
        );
    }
    out.push_str(&QUESTION_SINGLE_FIXTURE.replace('\n', "\r\n"));
    out.into_bytes()
}

fn scrollable_working_transcript() -> Vec<u8> {
    let mut out = String::from("\x1b[?2004h");
    for turn in 1..=45 {
        let _ = write!(
            out,
            "❯ Check tide-pool station {turn:02}.\r\n\r\n\
             ⏺ Station {turn:02} calibration matches the harbour table.\r\n\r\n"
        );
    }
    out.push_str("✻ Running workspace tests... (esc to interrupt)\r\n");
    out.into_bytes()
}

fn simple_claude_catalog() -> SyncAgentModelCatalog {
    SyncAgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Claude as i32,
        fetched_at_ms: 1,
        models: vec![
            SyncAgentModelOption {
                id: "claude-sonnet-5-5".into(),
                label: "Sonnet 5.5".into(),
                description: "Fast everyday coding".into(),
                efforts: vec!["low".into(), "medium".into()],
                default_effort: "medium".into(),
                more: false,
                badge: String::new(),
                badge_warning: false,
                notice: String::new(),
                effort_options: Vec::new(),
                effort_description: String::new(),
            },
            SyncAgentModelOption {
                id: "claude-haiku-5-5".into(),
                label: "Haiku 5.5".into(),
                description: "Quick answers".into(),
                efforts: Vec::new(),
                default_effort: String::new(),
                more: false,
                badge: String::new(),
                badge_warning: false,
                notice: String::new(),
                effort_options: Vec::new(),
                effort_description: String::new(),
            },
        ],
    }
}

fn add_deep_scrollback_panel(
    app: &mut HorizonApp,
    kind: PanelKind,
    replay: &[u8],
    scrollback_lines: usize,
) -> (PanelId, CapturedWrites) {
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
    let (terminal, handle) = Terminal::spawn_synced_mirror(40, 120, scrollback_lines);
    let writes: CapturedWrites = Arc::new(Mutex::new(Vec::new()));
    let sink_writes = Arc::clone(&writes);
    handle.set_input_sink(Some(Arc::new(
        move |bytes: &[u8], _: horizon_core::sync::MirrorInputKind| {
            sink_writes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(bytes.to_vec());
        },
    )));
    terminal.feed_static_bytes(replay);
    let next_id = app.board.panels.iter().map(|p| p.id.0).max().unwrap_or(0) + 1;
    let panel_id = PanelId(next_id);
    let mut panel = Panel::from_content(panel_id, ws, kind, PanelContent::Terminal(terminal));
    panel.layout.position = [40.0, 40.0];
    panel.layout.size = [760.0, 520.0];
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    app.board.focus(panel_id);
    (panel_id, writes)
}

fn scroll_y(app: &HorizonApp, panel_id: PanelId) -> f32 {
    app.panel_render_caches
        .conversation_views
        .get(&panel_id)
        .map_or(0.0, ConversationView::scroll_offset_y)
}

fn is_at_bottom(app: &HorizonApp, panel_id: PanelId) -> bool {
    app.panel_render_caches
        .conversation_views
        .get(&panel_id)
        .is_some_and(ConversationView::is_following_tail)
}

fn press_and_release_key(ctx: &egui::Context, app: &mut HorizonApp, key: Key, modifiers: Modifiers) {
    let _ = frame(ctx, app, vec![key_press(key, modifiers)]);
    let _ = frame(ctx, app, vec![key_release(key, modifiers)]);
}

fn settle_scroll_animation(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) {
    for _ in 0..15 {
        let animating = app
            .panel_render_caches
            .conversation_views
            .get(&panel_id)
            .is_some_and(ConversationView::is_scroll_animating);
        if !animating {
            break;
        }
        let _ = frame(ctx, app, Vec::new());
    }
}

fn set_mid_scroll(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) -> f32 {
    let bottom = {
        let conv = app
            .panel_render_caches
            .conversation_views
            .get_mut(&panel_id)
            .expect("conversation view");
        conv.jump_to_latest();
        let _ = frame(ctx, app, Vec::new());
        scroll_y(app, panel_id)
    };
    let mid = (bottom * 0.5).max(120.0);
    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("conversation view")
        .set_scroll_offset_y(mid);
    let _ = frame(ctx, app, Vec::new());
    scroll_y(app, panel_id)
}

fn set_composer_focus(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId, focused: bool) {
    if let Some(composer) = app.panel_render_caches.conversation_composers.get_mut(&panel_id) {
        if focused {
            composer.request_focus();
        } else {
            composer.release_focus(ctx);
        }
    }
    let _ = frame(ctx, app, Vec::new());
    let _ = frame(ctx, app, Vec::new());
}

fn composer_cursor_index(ctx: &egui::Context, panel_id: PanelId) -> Option<usize> {
    let id = composer_text_edit_id(&format!("panel_{}", panel_id.0));
    TextEdit::load_state(ctx, id)
        .and_then(|state| state.cursor.char_range())
        .map(|range| range.primary.index.into())
}

fn set_composer_cursor(ctx: &egui::Context, panel_id: PanelId, char_idx: usize) {
    let id = composer_text_edit_id(&format!("panel_{}", panel_id.0));
    let mut state = TextEdit::load_state(ctx, id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(CCursorRange::one(CCursor::new(char_idx))));
    state.store(ctx, id);
}

fn assert_conversation_scroll_outcome(app: &HorizonApp, panel_id: PanelId, key: Key, label: &str, before: f32) {
    let after = scroll_y(app, panel_id);
    match key {
        Key::PageUp => assert!(after < before - 100.0, "{label}: {before} -> {after}"),
        Key::PageDown => assert!(after > before + 100.0, "{label}: {before} -> {after}"),
        Key::Home => assert!(after <= 1.0, "{label} must reach top, got {after}"),
        Key::End => {
            assert!(
                after > before + 100.0,
                "{label} must jump to bottom: {before} -> {after}"
            );
            assert!(is_at_bottom(app, panel_id), "{label} must follow tail");
        }
        _ => unreachable!(),
    }
}

fn assert_focused_draft_nav_matrix(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    panel_id: PanelId,
    writes: &Arc<Mutex<Vec<Vec<u8>>>>,
) {
    let draft = "first tide line\nsecond tide line";
    let line2_start = "first tide line\n".chars().count();
    let line2_mid = line2_start + 7;
    let line2_end = draft.chars().count();
    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .draft
        .set_text(draft)
        .expect("set draft");
    set_composer_focus(ctx, app, panel_id, true);
    let _ = take_writes(writes);

    for &(key, mods, label) in &EIGHT_NAV_KEYS {
        let before = set_mid_scroll(ctx, app, panel_id);
        set_composer_cursor(ctx, panel_id, line2_mid);
        let _ = take_writes(writes);
        press_and_release_key(ctx, app, key, mods);
        let pty = take_writes(writes);
        assert!(
            pty.is_empty(),
            "focused-draft {label} must write 0 PTY bytes, got {pty:?}"
        );
        let after = scroll_y(app, panel_id);
        let cursor = composer_cursor_index(ctx, panel_id);
        if mods == Modifiers::NONE && key == Key::Home {
            assert!((after - before).abs() < 0.5, "plain Home with draft must not scroll");
            assert_eq!(
                cursor,
                Some(line2_start),
                "plain Home must move caret to start of line 2"
            );
        } else if mods == Modifiers::NONE && key == Key::End {
            assert!((after - before).abs() < 0.5, "plain End with draft must not scroll");
            assert_eq!(cursor, Some(line2_end), "plain End must move caret to end of line 2");
        } else {
            assert_eq!(
                cursor,
                Some(line2_mid),
                "focused-draft {label} must not move composer caret"
            );
            settle_scroll_animation(ctx, app, panel_id);
            assert_conversation_scroll_outcome(app, panel_id, key, &format!("focused-draft {label}"), before);
        }
    }
}

#[test]
fn nav_key_matrix_unfocused_and_focused_composer_empty_and_with_draft() {
    let replay = scrollable_transcript(60);
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(&mut app, PanelKind::Claude, &replay, [40.0, 40.0], [760.0, 520.0]);
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "scrollable doc", |conv| {
        conv.current().is_some_and(|d| d.blocks.len() >= 80)
    });
    let _ = take_writes(&writes);

    // 1. Composer unfocused: all 8 keys scroll the conversation and write 0 PTY bytes.
    set_composer_focus(&ctx, &mut app, panel_id, false);
    let _ = take_writes(&writes);
    for &(key, mods, label) in &EIGHT_NAV_KEYS {
        let before = set_mid_scroll(&ctx, &mut app, panel_id);
        let _ = take_writes(&writes);
        press_and_release_key(&ctx, &mut app, key, mods);
        let pty = take_writes(&writes);
        assert!(pty.is_empty(), "unfocused {label} must write 0 PTY bytes, got {pty:?}");
        settle_scroll_animation(&ctx, &mut app, panel_id);
        assert_conversation_scroll_outcome(&app, panel_id, key, &format!("unfocused {label}"), before);
    }

    // 2. Composer focused, empty draft: plain Home/End belong to composer (0 scroll, 0 PTY),
    // while PageUp/PageDown and all Ctrl variants still scroll conversation (0 PTY).
    set_composer_focus(&ctx, &mut app, panel_id, true);
    let _ = take_writes(&writes);
    for &(key, mods, label) in &EIGHT_NAV_KEYS {
        let before = set_mid_scroll(&ctx, &mut app, panel_id);
        let _ = take_writes(&writes);
        press_and_release_key(&ctx, &mut app, key, mods);
        let pty = take_writes(&writes);
        assert!(
            pty.is_empty(),
            "focused-empty {label} must write 0 PTY bytes, got {pty:?}"
        );
        let composer_owns = mods == Modifiers::NONE && matches!(key, Key::Home | Key::End);
        if composer_owns {
            let after = scroll_y(&app, panel_id);
            assert!(
                (after - before).abs() < 0.5,
                "focused-empty {label} belongs to composer and must not scroll: {before} -> {after}"
            );
        } else {
            settle_scroll_animation(&ctx, &mut app, panel_id);
            assert_conversation_scroll_outcome(&app, panel_id, key, &format!("focused-empty {label}"), before);
        }
    }

    // 3. Composer focused with multi-line draft.
    assert_focused_draft_nav_matrix(&ctx, &mut app, panel_id, &writes);
}

fn assert_all_eight_nav_keys_do_not_scroll_or_write(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    panel_id: PanelId,
    writes: &Arc<Mutex<Vec<Vec<u8>>>>,
    expected_scroll: f32,
    surface: &str,
) {
    let _ = take_writes(writes);
    for &(key, mods, label) in &EIGHT_NAV_KEYS {
        press_and_release_key(ctx, app, key, mods);
        let pty = take_writes(writes);
        assert!(pty.is_empty(), "{surface} {label} must write 0 PTY bytes, got {pty:?}");
        assert!(
            (scroll_y(app, panel_id) - expected_scroll).abs() < 0.5,
            "{surface} {label} must not scroll conversation"
        );
    }
}

fn assert_card_blocks_all_eight_nav_keys(
    replay: &[u8],
    card_name: &str,
    ready: impl Fn(&horizon_core::ConversationSource) -> bool,
) {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(&mut app, PanelKind::Claude, replay, [40.0, 40.0], [760.0, 560.0]);
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, card_name, ready);
    for focused in [true, false] {
        set_composer_focus(&ctx, &mut app, panel_id, focused);
        let mid = set_mid_scroll(&ctx, &mut app, panel_id);
        assert_all_eight_nav_keys_do_not_scroll_or_write(
            &ctx,
            &mut app,
            panel_id,
            &writes,
            mid,
            &format!("{card_name} (focused={focused})"),
        );
    }
}

#[test]
fn nav_key_matrix_model_picker_open_cards_and_find_bar_keep_their_keys() {
    // 1. Model picker open: all 8 keys produce 0 conversation scroll and 0 PTY bytes,
    // and the model picker stays open and keeps its keys.
    {
        let replay = scrollable_transcript(60);
        let (_temp, ctx, mut app) = app_with_flag(true);
        let (panel_id, writes) =
            add_capturing_panel(&mut app, PanelKind::Claude, &replay, [40.0, 40.0], [760.0, 520.0]);
        app.sync.test_agent_catalogs = vec![simple_claude_catalog()];
        let _ = wait_for_conversation(&ctx, &mut app, panel_id, "picker doc", |conv| {
            conv.current().is_some_and(|d| d.blocks.len() >= 80)
        });
        let mid = set_mid_scroll(&ctx, &mut app, panel_id);
        app.panel_render_caches
            .conversation_composers
            .get_mut(&panel_id)
            .expect("composer")
            .open_model_picker_for_test();
        let _ = frame(&ctx, &mut app, Vec::new());
        assert!(app.panel_render_caches.conversation_composers[&panel_id].model_picker_open());

        assert_all_eight_nav_keys_do_not_scroll_or_write(&ctx, &mut app, panel_id, &writes, mid, "model-picker");
        assert!(
            app.panel_render_caches.conversation_composers[&panel_id].model_picker_open(),
            "model-picker must stay open across nav keys"
        );
        press_and_release_key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
        assert!(
            !app.panel_render_caches.conversation_composers[&panel_id].model_picker_open(),
            "Escape must close model picker"
        );
        assert!(
            take_writes(&writes).is_empty(),
            "Escape closing picker writes 0 PTY bytes"
        );
    }

    // 2. Permission card and 3. Question card (both focused and unfocused).
    assert_card_blocks_all_eight_nav_keys(&scrollable_permission_transcript(), "permission-card", |conv| {
        active_permission(conv.current().as_deref()).is_some()
    });
    assert_card_blocks_all_eight_nav_keys(&scrollable_question_transcript(), "question-card", |conv| {
        active_question(conv.current().as_deref()).is_some()
    });

    // 4. Find bar (toolbar SearchOverlay) focused: all 8 keys produce 0 scroll and 0 PTY bytes.
    {
        let replay = scrollable_transcript(60);
        let (_temp, ctx, mut app) = app_with_flag(true);
        let (panel_id, writes) =
            add_capturing_panel(&mut app, PanelKind::Claude, &replay, [40.0, 40.0], [760.0, 520.0]);
        let _ = wait_for_conversation(&ctx, &mut app, panel_id, "find bar doc", |conv| {
            conv.current().is_some_and(|d| d.blocks.len() >= 80)
        });
        let mid = set_mid_scroll(&ctx, &mut app, panel_id);
        app.search_overlay = Some(SearchOverlay::new());
        let _ = frame(&ctx, &mut app, vec![Event::Text("tide".to_owned())]);
        let _ = frame(&ctx, &mut app, Vec::new());
        assert!(
            app.search_overlay.as_ref().is_some_and(SearchOverlay::input_focused),
            "find bar must hold focus"
        );
        assert_all_eight_nav_keys_do_not_scroll_or_write(&ctx, &mut app, panel_id, &writes, mid, "find-bar");
    }
}

#[test]
fn page_step_moves_one_viewport_minus_one_line_and_returns_to_live_at_bottom() {
    let replay = scrollable_transcript(60);
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(&mut app, PanelKind::Claude, &replay, [40.0, 40.0], [760.0, 520.0]);
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "step doc", |conv| {
        conv.current().is_some_and(|d| d.blocks.len() >= 80)
    });
    set_composer_focus(&ctx, &mut app, panel_id, false);
    let _ = take_writes(&writes);

    let view_width = app.panel_render_caches.conversation_views[&panel_id]
        .last_scroll_rect()
        .width();
    let line_h = ConversationMetrics::for_view(view_width, 1.0, ResolvedTheme::Dark).body_line_height;

    // Warm the bottom three viewports once so slot heights in this region are exact
    // measured heights rather than pre-visit estimates.
    press_and_release_key(&ctx, &mut app, Key::PageUp, Modifiers::NONE);
    press_and_release_key(&ctx, &mut app, Key::PageUp, Modifiers::NONE);
    press_and_release_key(&ctx, &mut app, Key::PageUp, Modifiers::NONE);
    press_and_release_key(&ctx, &mut app, Key::End, Modifiers::NONE);
    settle_scroll_animation(&ctx, &mut app, panel_id);
    let _ = take_writes(&writes);

    let bottom_y = scroll_y(&app, panel_id);
    assert!(is_at_bottom(&app, panel_id));

    // First PageUp from bottom: shows Jump strip in same frame and steps by viewport - 1 line.
    press_and_release_key(&ctx, &mut app, Key::PageUp, Modifiers::NONE);
    let after_up1 = scroll_y(&app, panel_id);
    let scroll_h = app.panel_render_caches.conversation_views[&panel_id]
        .last_scroll_rect()
        .height();
    let expected_step = (scroll_h - line_h).max(1.0);
    assert!(
        ((bottom_y - after_up1) - expected_step).abs() <= 0.5,
        "first PageUp step {} should match viewport ({scroll_h}) - line ({line_h}) = {expected_step}",
        bottom_y - after_up1
    );
    assert!(!is_at_bottom(&app, panel_id));
    assert!(
        app.panel_render_caches.conversation_views[&panel_id]
            .last_jump_to_live_rect()
            .is_some(),
        "Jump to live strip must appear on the same frame as PageUp"
    );

    // Second PageUp moves by the exact same viewport - 1 line step.
    press_and_release_key(&ctx, &mut app, Key::PageUp, Modifiers::NONE);
    let after_up2 = scroll_y(&app, panel_id);
    assert!(
        ((after_up1 - after_up2) - expected_step).abs() <= 0.5,
        "second PageUp step {} should match {expected_step}",
        after_up1 - after_up2
    );

    // PageDown moves forward by exact viewport - 1 line.
    press_and_release_key(&ctx, &mut app, Key::PageDown, Modifiers::NONE);
    let after_down1 = scroll_y(&app, panel_id);
    assert!(
        ((after_down1 - after_up2) - expected_step).abs() <= 0.5,
        "PageDown step {} should match {expected_step}",
        after_down1 - after_up2
    );

    // Second PageDown returns directly to live tail and hides the Jump strip.
    press_and_release_key(&ctx, &mut app, Key::PageDown, Modifiers::NONE);
    assert!(is_at_bottom(&app, panel_id), "PageDown back to bottom must follow tail");
    assert!(
        app.panel_render_caches.conversation_views[&panel_id]
            .last_jump_to_live_rect()
            .is_none(),
        "Jump to live strip must hide when returning to live tail"
    );
    assert!(take_writes(&writes).is_empty());
}

/// Space above the first block, plus one point for rounding.
fn top_pad(app: &HorizonApp, panel_id: PanelId) -> f32 {
    let width = app.panel_render_caches.conversation_views[&panel_id]
        .last_scroll_rect()
        .width();
    ConversationMetrics::for_view(width, 1.0, ResolvedTheme::Dark).scroll_pad_top + 1.0
}

#[test]
fn home_jumps_to_loaded_top_and_requests_older_page_via_exposed_hook() {
    // Generate > 2,400 logical lines so ConversationSource has unloaded older scrollback.
    let replay = scrollable_transcript(700);
    let (_temp, ctx, mut app) = quiet_conversation_app();
    let (panel_id, writes) = add_deep_scrollback_panel(&mut app, PanelKind::Claude, &replay, 8_000);
    wait_for_panels_settled(&ctx, &mut app, &[panel_id]);
    let _ = take_writes(&writes);

    {
        let panel = app.board.panel(panel_id).expect("panel");
        assert!(
            panel.conversation().has_more_history_above(),
            "deep transcript must have unloaded older scrollback above the 2,000-line tail window"
        );
        assert_eq!(panel.conversation().older_page_count(), 0);
    }

    // Press Ctrl+Home while composer is focused: scrolls to the top of loaded
    // history (right below any unloaded top reserve), writes 0 PTY bytes, and
    // asks ConversationSource for the page above via jump_to_history_top -> request_older_page.
    let before = scroll_y(&app, panel_id);
    assert!(before > 500.0);
    press_and_release_key(&ctx, &mut app, Key::Home, Modifiers::CTRL);
    assert!(take_writes(&writes).is_empty(), "Ctrl+Home must write 0 PTY bytes");
    settle_scroll_animation(&ctx, &mut app, panel_id);
    let loaded_top = app.panel_render_caches.conversation_views[&panel_id].top_reserve_height();
    let after_home = scroll_y(&app, panel_id);
    assert!(
        after_home < before && (after_home - loaded_top).abs() <= top_pad(&app, panel_id),
        "Ctrl+Home must animate to top of loaded history (loaded_top={loaded_top}, before={before}, got={after_home})"
    );
    assert!(
        app.conversation_worker.wait_until_idle(Duration::from_secs(5)),
        "worker must finish older-page job"
    );
    let _ = frame(&ctx, &mut app, Vec::new());
    let loaded_after_home = app
        .board
        .panel(panel_id)
        .expect("panel")
        .conversation()
        .older_page_count();
    assert!(
        loaded_after_home >= 1,
        "Home/Ctrl+Home must request at least one older page through jump_to_history_top (got {loaded_after_home})"
    );

    // Away/remote call to the exposed hook animates to loaded top without scheduling local paging.
    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("view")
        .jump_to_latest();
    let _ = frame(&ctx, &mut app, Vec::new());
    assert!(
        app.conversation_worker.wait_until_idle(Duration::from_secs(5)),
        "worker must finish releasing older pages at live bottom"
    );
    let _ = frame(&ctx, &mut app, Vec::new());
    let (remote_status, remote_scheduled_job) = {
        let view = app
            .panel_render_caches
            .conversation_views
            .get_mut(&panel_id)
            .expect("view");
        let panel = app.board.panel_mut(panel_id).expect("panel");
        assert!(!panel.conversation().is_page_job_in_flight());
        let status = jump_to_history_top(view, panel, &app.conversation_worker, true);
        (status, panel.conversation().is_page_job_in_flight())
    };
    assert_eq!(
        remote_status, None,
        "remote jump_to_history_top must not schedule local paging"
    );
    assert!(
        !remote_scheduled_job,
        "remote jump_to_history_top must leave page worker idle"
    );
    let _ = frame(&ctx, &mut app, Vec::new());
    settle_scroll_animation(&ctx, &mut app, panel_id);
    let remote_loaded_top = app.panel_render_caches.conversation_views[&panel_id].top_reserve_height();
    let after_remote_home = scroll_y(&app, panel_id);
    assert!(
        (after_remote_home - remote_loaded_top).abs() <= top_pad(&app, panel_id),
        "remote jump_to_history_top must animate to loaded top (loaded_top={remote_loaded_top}, got={after_remote_home})"
    );
}

#[test]
fn terminal_view_still_forwards_all_eight_nav_keys_to_pty() {
    let replay = scrollable_transcript(60);
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(&mut app, PanelKind::Claude, &replay, [40.0, 40.0], [760.0, 520.0]);
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    app.board
        .panel_mut(panel_id)
        .expect("panel")
        .set_view(PanelView::Terminal);
    let _ = frame(&ctx, &mut app, Vec::new());
    let _ = frame(&ctx, &mut app, Vec::new());
    let _ = take_writes(&writes);

    let expected: [(Key, Modifiers, &[u8], &str); 8] = [
        (Key::PageUp, Modifiers::NONE, b"\x1b[5~", "PageUp"),
        (Key::PageDown, Modifiers::NONE, b"\x1b[6~", "PageDown"),
        (Key::Home, Modifiers::NONE, b"\x1b[H", "Home"),
        (Key::End, Modifiers::NONE, b"\x1b[F", "End"),
        (Key::PageUp, Modifiers::CTRL, b"\x1b[5;5~", "Ctrl+PageUp"),
        (Key::PageDown, Modifiers::CTRL, b"\x1b[6;5~", "Ctrl+PageDown"),
        (Key::Home, Modifiers::CTRL, b"\x1b[1;5H", "Ctrl+Home"),
        (Key::End, Modifiers::CTRL, b"\x1b[1;5F", "Ctrl+End"),
    ];
    for (key, mods, expected_bytes, label) in expected {
        let _ = frame(&ctx, &mut app, vec![key_press(key, mods)]);
        let _ = frame(&ctx, &mut app, vec![key_release(key, mods)]);
        let got: Vec<u8> = take_writes(&writes).into_iter().flatten().collect();
        assert_eq!(
            got.as_slice(),
            expected_bytes,
            "Terminal view must still forward {label} bytes unchanged"
        );
    }
}

#[test]
fn stop_guard_escape_path_is_unchanged_with_nav_key_filter() {
    let replay = scrollable_working_transcript();
    let (_temp, ctx, mut app) = app_with_flag(true);
    let mut clock = TestClock::new(&ctx);
    let (panel_id, writes) = add_capturing_panel(&mut app, PanelKind::Claude, &replay, [40.0, 40.0], [760.0, 520.0]);
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    set_composer_focus(&ctx, &mut app, panel_id, true);
    let _ = take_writes(&writes);

    // 1. Composer focused while working: PageUp + Escape in same frame scrolls
    //    conversation (0 nav bytes) and sends exactly one 0x1b through StopGuard.
    let before = scroll_y(&app, panel_id);
    let _ = frame(
        &ctx,
        &mut app,
        vec![
            key_press(Key::PageUp, Modifiers::NONE),
            key_press(Key::Escape, Modifiers::NONE),
        ],
    );
    let _ = frame(
        &ctx,
        &mut app,
        vec![
            key_release(Key::PageUp, Modifiers::NONE),
            key_release(Key::Escape, Modifiers::NONE),
        ],
    );
    assert!(scroll_y(&app, panel_id) < before - 100.0, "PageUp must scroll");
    assert_eq!(
        take_writes(&writes),
        vec![vec![0x1b]],
        "focused Escape must fire one 0x1b interrupt while PageUp writes 0 bytes"
    );

    // 2. Second Escape inside the StopGuard window is swallowed (both focused
    //    and after releasing composer focus).
    clock.advance(Duration::from_millis(100));
    press_and_release_key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(
        take_writes(&writes).is_empty(),
        "focused second Escape inside StopGuard window must be swallowed"
    );
    set_composer_focus(&ctx, &mut app, panel_id, false);
    clock.advance(Duration::from_millis(100));
    press_and_release_key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(
        take_writes(&writes).is_empty(),
        "unfocused Escape inside StopGuard window must still be swallowed"
    );

    // 3. Outside the StopGuard window with composer unfocused, PageUp + Escape
    //    still scrolls with 0 nav bytes and forwards 0x1b cleanly.
    app.board.panel_mut(panel_id).expect("panel").stop_guard_mut().reset();
    let before2 = scroll_y(&app, panel_id);
    let _ = frame(
        &ctx,
        &mut app,
        vec![
            key_press(Key::PageUp, Modifiers::NONE),
            key_press(Key::Escape, Modifiers::NONE),
        ],
    );
    let _ = frame(
        &ctx,
        &mut app,
        vec![
            key_release(Key::PageUp, Modifiers::NONE),
            key_release(Key::Escape, Modifiers::NONE),
        ],
    );
    assert!(
        scroll_y(&app, panel_id) < before2 - 100.0,
        "unfocused PageUp must scroll"
    );
    assert_eq!(
        take_writes(&writes),
        vec![vec![0x1b]],
        "unfocused Escape outside StopGuard window must still forward 0x1b"
    );
}

#[test]
fn nav_key_transitions_settle_to_zero_idle_repaints() {
    let replay = scrollable_transcript(60);
    let (_temp, ctx, mut app) = quiet_conversation_app();
    let (panel_id, writes) = add_capturing_panel(&mut app, PanelKind::Claude, &replay, [40.0, 40.0], [760.0, 520.0]);
    wait_for_panels_settled(&ctx, &mut app, &[panel_id]);
    set_composer_focus(&ctx, &mut app, panel_id, false);
    let _ = take_writes(&writes);
    let mut clock = ctx.input(|i| i.time) + 1.0;

    let steps: [(Key, Modifiers, &str); 6] = [
        (Key::PageUp, Modifiers::NONE, "after PageUp"),
        (Key::PageDown, Modifiers::NONE, "after PageDown"),
        (Key::Home, Modifiers::NONE, "after Home"),
        (Key::PageUp, Modifiers::NONE, "after no-op PageUp at top"),
        (Key::End, Modifiers::NONE, "after End"),
        (Key::PageDown, Modifiers::NONE, "after no-op PageDown at bottom"),
    ];
    for (key, mods, label) in steps {
        press_and_release_key(&ctx, &mut app, key, mods);
        assert!(take_writes(&writes).is_empty(), "{label} wrote PTY bytes");
        let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
        assert_idle_steps_quiet(&ctx, &mut app, &mut clock, false, 24, Duration::from_millis(900), label);
    }
}

#[test]
fn scroll_animation_end_home_cancel_and_reduced_motion_settle_to_zero_idle_repaints() {
    let replay = scrollable_transcript(80);
    let (_temp, ctx, mut app) = quiet_conversation_app();
    let (panel_id, writes) = add_capturing_panel(&mut app, PanelKind::Claude, &replay, [40.0, 40.0], [760.0, 520.0]);
    wait_for_panels_settled(&ctx, &mut app, &[panel_id]);
    set_composer_focus(&ctx, &mut app, panel_id, false);
    let _ = take_writes(&writes);

    // 1. Home animates across frames and settles to zero idle repaints once landed.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Home, Modifiers::NONE)]);
    assert!(
        app.panel_render_caches.conversation_views[&panel_id].is_scroll_animating(),
        "Home must start scroll animation when motion is enabled"
    );
    let _ = frame(&ctx, &mut app, vec![key_release(Key::Home, Modifiers::NONE)]);
    settle_scroll_animation(&ctx, &mut app, panel_id);
    assert!(scroll_y(&app, panel_id) <= 1.0);
    let mut clock = ctx.input(|i| i.time) + 0.5;
    let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    assert_idle_steps_quiet(
        &ctx,
        &mut app,
        &mut clock,
        false,
        24,
        Duration::from_millis(900),
        "after Home animation lands",
    );

    // 2. End animates back to live bottom and settles to zero idle repaints.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::End, Modifiers::NONE)]);
    assert!(
        app.panel_render_caches.conversation_views[&panel_id].is_scroll_animating(),
        "End must start scroll animation when far from bottom"
    );
    let _ = frame(&ctx, &mut app, vec![key_release(Key::End, Modifiers::NONE)]);
    settle_scroll_animation(&ctx, &mut app, panel_id);
    assert!(is_at_bottom(&app, panel_id));
    clock = ctx.input(|i| i.time) + 0.5;
    let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    assert_idle_steps_quiet(
        &ctx,
        &mut app,
        &mut clock,
        false,
        24,
        Duration::from_millis(900),
        "after End animation lands",
    );

    // 3. Home cancelled mid-flight by PageDown stops animating immediately and idles quietly.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Home, Modifiers::NONE)]);
    assert!(app.panel_render_caches.conversation_views[&panel_id].is_scroll_animating());
    let _ = frame(&ctx, &mut app, vec![key_press(Key::PageDown, Modifiers::NONE)]);
    assert!(
        !app.panel_render_caches.conversation_views[&panel_id].is_scroll_animating(),
        "PageDown must cancel active Home animation within one frame"
    );
    let _ = frame(
        &ctx,
        &mut app,
        vec![
            key_release(Key::Home, Modifiers::NONE),
            key_release(Key::PageDown, Modifiers::NONE),
        ],
    );
    clock = ctx.input(|i| i.time) + 0.5;
    let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    assert_idle_steps_quiet(
        &ctx,
        &mut app,
        &mut clock,
        false,
        24,
        Duration::from_millis(900),
        "after animation cancelled by PageDown",
    );

    // 4. Reduced motion (`animation_time = 0.0`) jumps immediately with zero animation frames and zero idle repaints.
    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Home, Modifiers::NONE)]);
    assert!(!app.panel_render_caches.conversation_views[&panel_id].is_scroll_animating());
    assert!(scroll_y(&app, panel_id) <= 1.0);
    let _ = frame(&ctx, &mut app, vec![key_release(Key::Home, Modifiers::NONE)]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::End, Modifiers::NONE)]);
    assert!(!app.panel_render_caches.conversation_views[&panel_id].is_scroll_animating());
    assert!(is_at_bottom(&app, panel_id));
    let _ = frame(&ctx, &mut app, vec![key_release(Key::End, Modifiers::NONE)]);
    clock = ctx.input(|i| i.time) + 0.5;
    let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    assert_idle_steps_quiet(
        &ctx,
        &mut app,
        &mut clock,
        false,
        24,
        Duration::from_millis(900),
        "after reduced-motion Home and End",
    );
    assert!(take_writes(&writes).is_empty());
}
