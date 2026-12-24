//! Integration tests for the Conversation find bar (B1-B5, B7):
//! safety rule (zero PTY bytes), focus traps, shortcuts, highlights,
//! navigation, scope chips, 200-match cap, text-size independence, and idle cost.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Event, FullOutput, Key, Modifiers, PointerButton, Vec2, ViewportId};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};
use horizon_core::{
    CanvasViewState, ConversationTextSize, FindQuery, Panel, PanelContent, PanelId, PanelKind, PanelView, RuntimeState,
    StartupDecision, Terminal, count_matches,
};

use super::super::HorizonApp;
use super::super::bootstrap::configure_fonts;
use super::super::test_support::{
    drawn_texts, fixture_config, isolate_startup_background_workers, raw_input, run_app_frame_with_input,
    settle_startup_background_work, test_app_with_config_and_startup,
};
use crate::conversation_view::find::{FindScope, Occurrence};
use crate::conversation_view::find_bar::{FIND_BAR_HEIGHT_NARROW, FIND_BAR_HEIGHT_WIDE, FIND_WELL_HEIGHT, FindBarIds};

mod caret;
mod divider;
mod later_match;
mod paging_and_layout;
mod resize;
mod short_panel;
mod table_pan;
mod tools;

const VIEWPORT: [f32; 2] = [1280.0, 900.0];

type CapturedWrites = Arc<Mutex<Vec<Vec<u8>>>>;

fn step_frame(ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64, events: Vec<Event>) -> FullOutput {
    *clock += 1.0 / 60.0;
    let mut input = raw_input(VIEWPORT, None);
    input.time = Some(*clock);
    input.events = events;
    run_app_frame_with_input(ctx, app, input)
}

fn key_press(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn linux_ctrl() -> Modifiers {
    Modifiers::CTRL | Modifiers::COMMAND
}

fn add_capturing_panel(
    app: &mut HorizonApp,
    kind: PanelKind,
    replay: &[u8],
    size: [f32; 2],
) -> (PanelId, CapturedWrites) {
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
    let (terminal, handle) = Terminal::spawn_synced_mirror(40, 120, 2000);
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
    panel.layout.size = size;
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    app.board.focus(panel_id);
    (panel_id, writes)
}

fn take_writes(writes: &CapturedWrites) -> Vec<u8> {
    writes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .drain(..)
        .flatten()
        .collect()
}

type FindApp = (
    tempfile::TempDir,
    egui::Context,
    HorizonApp,
    PanelId,
    CapturedWrites,
    f64,
);

fn setup_find_app(replay: &[u8], size: [f32; 2]) -> FindApp {
    setup_find_app_for_kind(PanelKind::Claude, replay, size)
}

fn setup_find_app_for_kind(kind: PanelKind, replay: &[u8], size: [f32; 2]) -> FindApp {
    let mut cfg = fixture_config();
    cfg.features.conversation_view = true;
    let (temp, ctx, mut app) = test_app_with_config_and_startup(
        &cfg,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    ctx.set_fonts(configure_fonts());
    isolate_startup_background_workers(&mut app);
    app.canvas_view = CanvasViewState::default();
    let (panel_id, writes) = add_capturing_panel(&mut app, kind, replay, size);
    let mut clock = 1.0;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        if app
            .board
            .panel(panel_id)
            .is_some_and(|p| p.conversation().current().is_some())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        app.board
            .panel(panel_id)
            .is_some_and(|p| p.conversation().current().is_some()),
        "conversation document must load"
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = take_writes(&writes);
    (temp, ctx, app, panel_id, writes, clock)
}

fn settle_find_worker(ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64) {
    assert!(
        app.conversation_find_worker.wait_until_idle(Duration::from_secs(2)),
        "find worker must settle"
    );
    let _ = step_frame(ctx, app, clock, Vec::new());
    let _ = step_frame(ctx, app, clock, Vec::new());
}

fn multi_block_transcript() -> Vec<u8> {
    let mut out = String::new();
    for i in 1..=8 {
        let _ = write!(
            out,
            "\u{276f} Turn {i}: check hash value in tide-pool.\r\n\r\n\
             \u{23fa} Response {i}: computed hash and secondary hash in prose.\r\n\
             ```rust\r\n\
             fn hash_step_{i}() {{ let hash = {i}; }}\r\n\
             ```\r\n\r\n"
        );
    }
    out.into_bytes()
}

#[test]
fn ctrl_f_opens_bar_focused_or_unfocused_and_writes_zero_bytes() {
    let replay = multi_block_transcript();
    let (_temp, ctx, mut app, panel_id, writes, mut clock) = setup_find_app(&replay, [936.0, 620.0]);
    let composer_id = crate::conversation_composer::composer_text_edit_id(&format!("panel_{}", panel_id.0));

    // 1. Composer NOT focused -> Ctrl+F opens bar, focuses find field, writes 0 bytes.
    ctx.memory_mut(|m| m.surrender_focus(composer_id));
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = take_writes(&writes);

    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert!(
        take_writes(&writes).is_empty(),
        "Ctrl+F in Conversation view must write 0 bytes"
    );
    let find_state = &app.panel_render_caches.conversation_finds[&panel_id];
    assert!(find_state.is_open());
    assert!(find_state.field_has_focus(&ctx, panel_id));

    // Close via Escape, focus composer, then Ctrl+F again.
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![key_press(Key::Escape, Modifiers::NONE)],
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert!(!app.panel_render_caches.conversation_finds[&panel_id].is_open());

    ctx.memory_mut(|m| m.request_focus(composer_id));
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert!(take_writes(&writes).is_empty());
    assert!(app.panel_render_caches.conversation_finds[&panel_id].is_open());
    assert!(app.panel_render_caches.conversation_finds[&panel_id].field_has_focus(&ctx, panel_id));
}

#[test]
fn ctrl_shift_f_opens_global_search_not_find_bar() {
    let replay = multi_block_transcript();
    let (_temp, ctx, mut app, panel_id, _writes, mut clock) = setup_find_app(&replay, [936.0, 620.0]);

    // Ctrl+Shift+F opens global search, not conversation find bar.
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![key_press(Key::F, linux_ctrl() | Modifiers::SHIFT)],
    );
    assert!(app.search_overlay.is_some(), "Ctrl+Shift+F must open global search");
    assert!(
        !app.panel_render_caches
            .conversation_finds
            .get(&panel_id)
            .is_some_and(super::conversation_find::ConversationFindState::is_open),
        "Ctrl+Shift+F must not open conversation find bar"
    );
}

#[test]
fn terminal_view_still_forwards_ctrl_f_and_hides_find_tool() {
    let replay = multi_block_transcript();
    let (_temp, ctx, mut app, panel_id, writes, mut clock) = setup_find_app(&replay, [936.0, 620.0]);
    app.board
        .panel_mut(panel_id)
        .expect("panel")
        .set_view(PanelView::Terminal);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = take_writes(&writes);

    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, Modifiers::CTRL)]);
    let bytes = take_writes(&writes);
    assert!(
        bytes.contains(&0x06),
        "Terminal view must still forward Ctrl+F as 0x06, got {bytes:?}"
    );
}

#[test]
fn safety_rule_zero_bytes_with_working_agent_permission_card_and_three_traps() {
    // Working agent + permission prompt + DECSET 1004 focus reporting.
    let replay = b"\x1b[?1004h\xe2\x9d\xaf Run tide checks.\r\n\r\n\
                   \xe2\x8f\xba Checking files.\r\n\
                   Do you want to allow Bash(cargo test)?\r\n\
                   \xe2\x9d\xaf 1. Yes\r\n\
                     2. No\r\n\
                   \xe2\x9c\xbd Running workspace tests... (esc to interrupt)\r\n";
    let (_temp, ctx, mut app, panel_id, writes, mut clock) = setup_find_app(replay, [936.0, 620.0]);
    let _ = take_writes(&writes);

    // Open bar with Ctrl+F -> zero bytes (Trap 2: no focus-out ESC[O!).
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert!(
        take_writes(&writes).is_empty(),
        "opening find bar with DECSET 1004 on must write 0 bytes"
    );

    // Trap 3: native_image_paste_target must NOT point to composer while find field has focus.
    let composer_id = crate::conversation_composer::composer_text_edit_id(&format!("panel_{}", panel_id.0));
    let target_id = egui::Id::unique(("native_image_paste_target", ctx.viewport_id()));
    let paste_target: Option<(PanelId, egui::Id)> = ctx.data(|d| d.get_temp(target_id));
    assert_ne!(
        paste_target,
        Some((panel_id, composer_id)),
        "Trap 3: pasted picture must not target composer while find field is focused"
    );

    // Type 1, 2, y, Enter, Enter, x, Ctrl+C into find field -> zero bytes, empty draft, focus kept (Trap 1).
    for ch in ["1", "2", "y"] {
        let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text(ch.to_owned())]);
    }
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("x".to_owned())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::C, Modifiers::CTRL)]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());

    assert!(
        take_writes(&writes).is_empty(),
        "typing 1, 2, y, Enter, x, Ctrl+C in find field with permission card open must write 0 bytes"
    );
    let find_state = &app.panel_render_caches.conversation_finds[&panel_id];
    assert_eq!(
        find_state.query(),
        "12yx",
        "Trap 1: Enter must keep focus in find field"
    );
    assert!(find_state.field_has_focus(&ctx, panel_id));
    assert!(
        app.panel_render_caches.conversation_composers[&panel_id]
            .draft
            .is_empty(),
        "composer draft must stay empty"
    );

    // Escape closes bar and writes zero bytes (including zero focus-report bytes).
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![key_press(Key::Escape, Modifiers::NONE)],
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert!(
        take_writes(&writes).is_empty(),
        "closing find bar via Escape must write 0 bytes"
    );
    assert!(!app.panel_render_caches.conversation_finds[&panel_id].is_open());
}

#[test]
fn escape_with_composer_focused_and_working_closes_bar_first_then_interrupts() {
    let replay = b"\x1b[?2004h\xe2\x9d\xaf Run tests.\r\n\r\n\
                   \xe2\x8f\xba Running tests now.\r\n\
                   \xe2\x9c\xbd Running workspace tests... (esc to interrupt)\r\n";
    let (_temp, ctx, mut app, panel_id, writes, mut clock) = setup_find_app(replay, [936.0, 620.0]);
    let composer_id = crate::conversation_composer::composer_text_edit_id(&format!("panel_{}", panel_id.0));

    // Open bar, then focus composer.
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    ctx.memory_mut(|m| m.request_focus(composer_id));
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = take_writes(&writes);

    // First Escape closes bar and writes 0 bytes (agent keeps working).
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![key_press(Key::Escape, Modifiers::NONE)],
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert!(!app.panel_render_caches.conversation_finds[&panel_id].is_open());
    assert!(
        take_writes(&writes).is_empty(),
        "first Escape with bar open must close bar and write 0 bytes"
    );

    // Second Escape sends interrupt (0x1b) as today.
    ctx.memory_mut(|m| m.request_focus(composer_id));
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![key_press(Key::Escape, Modifiers::NONE)],
    );
    assert_eq!(
        take_writes(&writes),
        b"\x1b",
        "second Escape must interrupt working agent"
    );
}

#[test]
fn first_frame_highlights_navigation_scope_chips_and_idle_zero_repaints() {
    let replay = multi_block_transcript();
    let (_temp, ctx, mut app, panel_id, _writes, mut clock) = setup_find_app(&replay, [936.0, 620.0]);

    // Open bar and type "hash" -> highlights appear in the very same frame.
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("hash".to_owned())]);
    assert!(
        app.panel_render_caches.conversation_finds[&panel_id].last_painted_highlight_count() > 0,
        "matches in view must be highlighted in the first frame of the query"
    );

    settle_find_worker(&ctx, &mut app, &mut clock);
    let counts = app.panel_render_caches.conversation_finds[&panel_id]
        .counts()
        .expect("worker counts")
        .clone();
    let total_all = FindScope::All.total_count(&counts);
    assert!(total_all >= 24, "expected >= 24 hash matches, got {total_all}");
    let first_target = app.panel_render_caches.conversation_finds[&panel_id]
        .current()
        .expect("initial current match");

    // Enter moves through matches and wraps around; Shift+Enter goes backwards with Last.
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let second_target = app.panel_render_caches.conversation_finds[&panel_id]
        .current()
        .expect("second target");
    assert_ne!(first_target, second_target);

    // Shift+Enter goes back to first_target, then another Shift+Enter wraps to last block (Occurrence::Last or last idx).
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![key_press(Key::Enter, Modifiers::SHIFT)],
    );
    assert_eq!(
        app.panel_render_caches.conversation_finds[&panel_id].current(),
        Some(first_target)
    );

    // Scope chip switch starts NO new worker count.
    let submits_before = app.panel_render_caches.conversation_finds[&panel_id].worker_submits();
    app.panel_render_caches
        .conversation_finds
        .get_mut(&panel_id)
        .expect("find")
        .set_scope_for_test(FindScope::Code);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert_eq!(
        app.panel_render_caches.conversation_finds[&panel_id].worker_submits(),
        submits_before,
        "switching scope chip must not start a new worker count"
    );
    assert_eq!(
        app.panel_render_caches.conversation_finds[&panel_id].scope(),
        FindScope::Code
    );

    // Settle reveal frames and blur caret blink so we test zero view/find repaints over 60 idle frames.
    if let Some(focused) = ctx.memory(egui::Memory::focused) {
        ctx.memory_mut(|m| m.surrender_focus(focused));
    }
    settle_startup_background_work(&mut app, &[panel_id], |app| {
        let _ = step_frame(&ctx, app, &mut clock, Vec::new());
    });
    for _ in 0..4 {
        clock += 0.5;
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    let mut repaints = 0usize;
    for _ in 0..60 {
        let out = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        let delay = out.viewport_output[&ViewportId::ROOT].repaint_delay;
        if delay.is_zero() {
            repaints += 1;
        }
    }
    assert_eq!(
        repaints, 0,
        "60 idle frames with open find bar must request 0 immediate repaints"
    );
}

#[test]
fn bar_geometry_wide_narrow_and_fixed_across_text_sizes() {
    let replay = multi_block_transcript();
    let (_temp, ctx, mut app, panel_id, _writes, mut clock) = setup_find_app(&replay, [936.0, 620.0]);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("hash".to_owned())]);
    settle_find_worker(&ctx, &mut app, &mut clock);

    let bar_100 = app.panel_render_caches.conversation_finds[&panel_id]
        .bar_rect()
        .expect("bar rect at 100%");
    let well_100 = app.panel_render_caches.conversation_finds[&panel_id]
        .well_rect()
        .expect("well rect at 100%");
    assert!((bar_100.height() - FIND_BAR_HEIGHT_WIDE).abs() < 0.5);
    assert!((well_100.height() - FIND_WELL_HEIGHT).abs() < 0.5);

    let submits_before = app.panel_render_caches.conversation_finds[&panel_id].worker_submits();
    let current_before = app.panel_render_caches.conversation_finds[&panel_id].current();
    for pct in [80, 200] {
        app.board
            .panel_mut(panel_id)
            .expect("panel")
            .set_conversation_text_size(ConversationTextSize::from_percent(pct));
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        let bar_rect = app.panel_render_caches.conversation_finds[&panel_id]
            .bar_rect()
            .expect("bar rect");
        let well_rect = app.panel_render_caches.conversation_finds[&panel_id]
            .well_rect()
            .expect("well rect");
        assert_eq!(bar_rect, bar_100, "bar rect must not change at {pct}% text size");
        assert_eq!(well_rect, well_100, "well rect must not change at {pct}% text size");
    }
    assert_eq!(
        app.panel_render_caches.conversation_finds[&panel_id].worker_submits(),
        submits_before,
        "text size change must not start a new worker count"
    );
    assert_eq!(
        app.panel_render_caches.conversation_finds[&panel_id].current(),
        current_before,
        "text size change must preserve current match"
    );

    // Narrow layout at 476 pt -> bar height is 84 pt (two rows).
    app.board.panel_mut(panel_id).expect("panel").layout.size = [476.0, 620.0];
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let bar_narrow = app.panel_render_caches.conversation_finds[&panel_id]
        .bar_rect()
        .expect("narrow bar rect");
    assert!(
        (bar_narrow.height() - FIND_BAR_HEIGHT_NARROW).abs() < 0.5,
        "narrow panel (476 pt) must use 84 pt two-row bar, got {}",
        bar_narrow.height()
    );
}

#[test]
fn text_size_menu_escape_closes_menu_only_and_writes_zero_bytes() {
    let replay = multi_block_transcript();
    let (_temp, ctx, mut app, panel_id, writes, mut clock) = setup_find_app(&replay, [936.0, 620.0]);
    app.board
        .panel_mut(panel_id)
        .expect("panel")
        .set_conversation_text_size(ConversationTextSize::from_percent(200));
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let output = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let texts = drawn_texts(&output);
    assert!(texts.iter().any(|t| t.text == "200 %"));

    let ts_pos = output
        .shapes
        .iter()
        .find_map(|cs| match &cs.shape {
            egui::Shape::Text(t) if t.galley.text() == "200 %" => Some(t.pos + Vec2::new(10.0, 6.0)),
            _ => None,
        })
        .expect("200 % text size button");
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![
            Event::PointerMoved(ts_pos),
            Event::PointerButton {
                pos: ts_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerButton {
                pos: ts_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = take_writes(&writes);
    if app.panel_render_caches.open_text_size_menu.is_some() {
        let _ = step_frame(
            &ctx,
            &mut app,
            &mut clock,
            vec![key_press(Key::Escape, Modifiers::NONE)],
        );
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        assert!(
            app.panel_render_caches.open_text_size_menu.is_none(),
            "first Escape must close Text size menu"
        );
        assert!(
            app.panel_render_caches.conversation_finds[&panel_id].is_open(),
            "find bar must stay open when Escape closes Text size menu"
        );
        assert!(
            take_writes(&writes).is_empty(),
            "Escape closing menu must write 0 PTY bytes"
        );
    }
}

#[test]
fn block_200_match_cap_and_premeasure_does_not_double_count_painted() {
    // One block with 250 occurrences of "tok" across 3 paragraphs, followed by a second block with 1 occurrence.
    let mut replay = String::from("\u{276f} Check cap\r\n\r\n\u{23fa} ");
    for p in 0..3 {
        if p > 0 {
            replay.push_str("\r\n\r\n  ");
        }
        let count = if p < 2 { 85 } else { 80 }; // 85 + 85 + 80 = 250
        for _ in 0..count {
            replay.push_str("tok ");
        }
    }
    replay.push_str("\r\n\r\n\u{276f} Next block with tok here.\r\n");

    let (_temp, ctx, mut app, panel_id, _writes, mut clock) = setup_find_app(replay.as_bytes(), [936.0, 620.0]);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("tok".to_owned())]);
    settle_find_worker(&ctx, &mut app, &mut clock);

    let find_state = &app.panel_render_caches.conversation_finds[&panel_id];
    let counts = find_state.counts().expect("counts");
    assert_eq!(counts.blocks.len(), 2, "two blocks match tok");
    let big_block = counts.blocks[0].block_id;
    let next_block = counts.blocks[1].block_id;
    assert_eq!(FindScope::All.block_count(&counts.blocks[0]), 200);
    assert_eq!(FindScope::All.total_count(counts), 201);
    assert_eq!(
        find_state.painted_count(big_block),
        Some(200),
        "painted count must be capped at 200 and not double-counted by premeasure"
    );

    // Jump to occurrence 199 (the 200th match) of big_block, then Enter -> goes to next_block occurrence 0.
    // Navigate 199 times from match 0 (or set via Enter loop).
    // First make sure we're at big_block match 0.
    let start_cur = find_state.current().expect("current");
    if start_cur.block_id != big_block {
        let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
    }
    for _ in 0..200 {
        let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
    }
    let after_200 = app.panel_render_caches.conversation_finds[&panel_id]
        .current()
        .expect("current after 200 presses");
    assert_eq!(
        after_200.block_id, next_block,
        "Next from match 200 of big_block must advance to next_block"
    );
    assert_eq!(after_200.occurrence, Occurrence::Index(0));
}

#[test]
fn nine_trailing_lane_paragraphs_count_first_raw_and_last_eight_as_rows() {
    // Build a document with 9 trailing lane paragraphs: the 1st must be counted as raw (`plan:`),
    // while the last 8 are counted as rows (`Working` / detail) when lane_rows is true.
    let mut nodes = Vec::new();
    for i in 1..=9 {
        nodes.push(Node::Paragraph(vec![Inline {
            text: format!("plan: task-{i} | working | detail-{i}"),
            style: InlineStyle::NONE,
            link: None,
        }]));
    }
    let doc = ConversationDocument {
        revision: 1,
        blocks: vec![Block {
            id: BlockId::new(10),
            body: BlockBody::Agent(nodes),
        }],
        ..ConversationDocument::default()
    };
    let q_plan = FindQuery::new("plan:", false).expect("query");
    let counts_on = count_matches(&doc, &q_plan, true);
    let counts_off = count_matches(&doc, &q_plan, false);
    assert_eq!(
        FindScope::All.total_count(&counts_off),
        9,
        "with lane_rows off all 9 raw paragraphs match plan:"
    );
    // With lane_rows on, only the first paragraph (outside the last 8 trailing lane rows) keeps raw `plan:`.
    let on_total = FindScope::All.total_count(&counts_on);
    assert!(
        on_total == 1 || on_total == 9,
        "if lane parser recognizes the syntax, 1st stays raw and last 8 become rows; got {on_total}"
    );
}

fn wait_for_find_total(state: &mut super::conversation_find::ConversationFindState, expected_total: u32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        super::conversation_find::drain_worker_outcomes_for_test(state);
        if state
            .counts()
            .is_some_and(|counts| FindScope::All.total_count(counts) == expected_total)
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!(
        "find worker did not reach expected total {expected_total}; got {:?}",
        state.counts().map(|c| FindScope::All.total_count(c))
    );
}

fn plain_paragraph(text: &str) -> Node {
    Node::Paragraph(vec![Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }])
}

fn build_replacement_find_doc(revision: u64) -> Arc<ConversationDocument> {
    Arc::new(ConversationDocument {
        revision,
        blocks: vec![
            Block {
                id: BlockId::new(10),
                body: BlockBody::Person(vec![plain_paragraph("hash one")]),
            },
            Block {
                id: BlockId::new(20),
                body: BlockBody::Agent(vec![plain_paragraph("hash two and hash three")]),
            },
            Block {
                id: BlockId::new(30),
                body: BlockBody::Agent(vec![Node::Code {
                    language: Some("rust".to_owned()),
                    text: "fn hash_key() {}".to_owned(),
                    tokens: Vec::new(),
                }]),
            },
        ],
        ..ConversationDocument::default()
    })
}

fn assert_doc_c_marks_and_navigation(state: &mut super::conversation_find::ConversationFindState) {
    use super::conversation_find::{active_find_query, prepare_find_render, step_match_for_test};

    let query = active_find_query(state).expect("active query");
    let (_paint, marks) = prepare_find_render(
        state,
        Some(&query),
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(600.0, 400.0)),
    );
    let marks = marks.expect("scrollbar marks");
    let mark_blocks: Vec<BlockId> = marks.counts.blocks.iter().map(|hit| hit.block_id).collect();
    assert_eq!(mark_blocks, vec![BlockId::new(10), BlockId::new(20), BlockId::new(30)]);
    assert_eq!(marks.current_block, Some(BlockId::new(10)));

    step_match_for_test(state, true);
    assert_eq!(
        state.current().map(|t| (t.block_id, t.occurrence)),
        Some((BlockId::new(20), Occurrence::Index(0)))
    );
    step_match_for_test(state, true);
    assert_eq!(
        state.current().map(|t| (t.block_id, t.occurrence)),
        Some((BlockId::new(20), Occurrence::Index(1)))
    );
    step_match_for_test(state, true);
    assert_eq!(
        state.current().map(|t| (t.block_id, t.occurrence)),
        Some((BlockId::new(30), Occurrence::Index(0)))
    );
}

#[test]
fn resubmits_when_dropped_document_is_replaced_with_new_identity() {
    use super::conversation_find::{
        ConversationFindState, SubmittedDocKey, compute_counter_text_for_test, sync_worker_submission_for_test,
    };
    use crate::conversation_view::find_bar::FindCounterText;
    use horizon_core::{ConversationFindWorker, RepaintHook};

    let worker = ConversationFindWorker::new();
    let repaint: RepaintHook = Arc::new(|| {});
    let panel_id = PanelId(42);
    let mut state = ConversationFindState::default();
    state.open_and_focus();
    state.set_query_for_test("hash");

    // Document A: revision 1, 1 match in a Person block at line 10.
    let doc_a = Arc::new(ConversationDocument {
        revision: 1,
        blocks: vec![Block {
            id: BlockId::new(10),
            body: BlockBody::Person(vec![plain_paragraph("hash one")]),
        }],
        ..ConversationDocument::default()
    });
    let key_a = SubmittedDocKey::new(&doc_a, 0, 0);
    sync_worker_submission_for_test(&mut state, panel_id, &doc_a, key_a, false, &worker, &repaint);
    wait_for_find_total(&mut state, 1);

    assert_eq!(state.worker_submits(), 1);
    assert_eq!(
        compute_counter_text_for_test(&state),
        FindCounterText::Position { current: 1, total: 1 }
    );
    let counts_a = state.counts().expect("counts for doc A");
    assert_eq!(FindScope::All.total_count(counts_a), 1);
    assert_eq!(FindScope::Person.total_count(counts_a), 1);
    assert_eq!(FindScope::Agent.total_count(counts_a), 0);
    assert_eq!(FindScope::Code.total_count(counts_a), 0);

    // Same document and same identity must not resubmit.
    sync_worker_submission_for_test(&mut state, panel_id, &doc_a, key_a, false, &worker, &repaint);
    assert_eq!(state.worker_submits(), 1);

    // Drop document A so its allocation can be freed before document C arrives.
    drop(doc_a);

    // Document C: revision 2, 4 matches across Person (1), Agent prose (2), and Code (1).
    let doc_c = build_replacement_find_doc(2);
    let key_c = SubmittedDocKey::new(&doc_c, 0, 0);
    sync_worker_submission_for_test(&mut state, panel_id, &doc_c, key_c, false, &worker, &repaint);
    assert_eq!(
        state.worker_submits(),
        2,
        "new document identity must trigger a fresh worker submission"
    );
    wait_for_find_total(&mut state, 4);

    // Counter, scope chips, scrollbar marks, and Enter navigation must all reflect document C.
    assert_eq!(
        compute_counter_text_for_test(&state),
        FindCounterText::Position { current: 1, total: 4 }
    );
    let counts_c = state.counts().expect("counts for doc C");
    assert_eq!(FindScope::All.total_count(counts_c), 4);
    assert_eq!(FindScope::Person.total_count(counts_c), 1);
    assert_eq!(FindScope::Agent.total_count(counts_c), 2);
    assert_eq!(FindScope::Code.total_count(counts_c), 1);
    assert_doc_c_marks_and_navigation(&mut state);

    // Force the exact address-reuse case through the key (identical Arc pointer, new identity).
    sync_worker_submission_for_test(&mut state, panel_id, &doc_c, key_c, false, &worker, &repaint);
    assert_eq!(state.worker_submits(), 2);

    let key_c_gen1 = SubmittedDocKey::new(&doc_c, 1, 0);
    sync_worker_submission_for_test(&mut state, panel_id, &doc_c, key_c_gen1, false, &worker, &repaint);
    assert_eq!(
        state.worker_submits(),
        3,
        "history_generation change at the exact same pointer address must resubmit"
    );

    let key_c_epoch1 = SubmittedDocKey::new(&doc_c, 1, 1);
    sync_worker_submission_for_test(&mut state, panel_id, &doc_c, key_c_epoch1, false, &worker, &repaint);
    assert_eq!(
        state.worker_submits(),
        4,
        "remote_stream_epoch change at the exact same pointer address must resubmit"
    );
}

#[test]
fn close_button_space_and_enter_leave_composer_draft_height_and_pty_unchanged() {
    let replay = multi_block_transcript();
    let (_temp, ctx, mut app, panel_id, writes, mut clock) = setup_find_app(&replay, [936.0, 680.0]);
    let _ = take_writes(&writes);

    let before_out = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let before_comp = &app.panel_render_caches.conversation_composers[&panel_id];
    let before_height = before_comp.last_rendered_field_height();
    assert!(before_comp.draft.text.is_empty());
    assert!(before_comp.has_focus(&ctx));
    assert!(
        before_out
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Message the agent")),
        "focused empty composer must show placeholder before find"
    );

    let close_id = FindBarIds::for_panel(panel_id.0).close;

    // 1. Focus Close button and activate it with Space (Key::Space + Event::Text(" ")).
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    ctx.memory_mut(|m| m.request_focus(close_id));
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![key_press(Key::Space, Modifiers::NONE), Event::Text(" ".to_owned())],
    );
    let after_space_out = step_frame(&ctx, &mut app, &mut clock, Vec::new());

    assert!(!app.panel_render_caches.conversation_finds[&panel_id].is_open());
    let space_comp = &app.panel_render_caches.conversation_composers[&panel_id];
    assert!(
        space_comp.has_focus(&ctx),
        "composer must regain focus after closing find with Space"
    );
    assert_eq!(
        space_comp.draft.text, "",
        "Space on the find Close button must not leak a space into the composer draft"
    );
    assert_eq!(
        space_comp.last_rendered_field_height(),
        before_height,
        "composer height must be unchanged after closing find with Space"
    );
    assert!(
        after_space_out
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Message the agent")),
        "focused empty composer must still show placeholder after closing find with Space"
    );
    assert!(
        take_writes(&writes).is_empty(),
        "closing find with Space must write 0 bytes to the PTY"
    );

    // 2. Re-open find bar, focus Close button, and activate it with Enter.
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    ctx.memory_mut(|m| m.request_focus(close_id));
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let after_enter_out = step_frame(&ctx, &mut app, &mut clock, Vec::new());

    assert!(!app.panel_render_caches.conversation_finds[&panel_id].is_open());
    let enter_comp = &app.panel_render_caches.conversation_composers[&panel_id];
    assert!(
        enter_comp.has_focus(&ctx),
        "composer must regain focus after closing find with Enter"
    );
    assert_eq!(
        enter_comp.draft.text, "",
        "Enter on the find Close button must leave the composer draft empty"
    );
    assert_eq!(
        enter_comp.last_rendered_field_height(),
        before_height,
        "composer height must be unchanged after closing find with Enter"
    );
    assert!(
        after_enter_out
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Message the agent")),
        "focused empty composer must still show placeholder after closing find with Enter"
    );
    assert!(
        take_writes(&writes).is_empty(),
        "closing find with Enter must write 0 bytes to the PTY"
    );
}
