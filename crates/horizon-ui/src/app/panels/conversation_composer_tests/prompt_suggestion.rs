//! Full-`HorizonApp` tests for displaying an agent's dim prompt suggestion in
//! the Conversation composer and accepting it into the editable local draft
//! with plain `Tab` or `Space`.

use std::time::Duration;

use egui::{Event, Key, Modifiers};
use horizon_core::PanelKind;

use super::focus_height::{assert_idle_steps_quiet, quiet_conversation_app, run_idle_step, wait_for_panels_settled};
use super::{
    WORKING_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag, find_text_rect, frame, key_press, take_writes,
    wait_for_doc,
};
use crate::conversation_composer::composer_text_edit_id;

const SUGGESTION_TEXT: &str = "Check the afternoon tide log";
const SUGGESTION_HINT: &str = "Tab or Space to use suggestion · Enter sends";

pub(super) const CLAUDE_WITH_SUGGESTION: &[u8] = b"\
\x1b[?2004h\
\xe2\x9d\xaf Summarize the morning harbour checks.\r\n\
\r\n\
\xe2\x8f\xba All three morning harbour checks are recorded.\r\n\
\r\n\
\x1b[38;2;136;136;136m\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n\
\x1b[38;2;153;153;153m\xe2\x9d\xaf\xc2\xa0\x1b[39;7mC\x1b[27;2mheck the afternoon tide log\x1b[0m\r\n\
\x1b[38;2;136;136;136m\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n\
\x1b[39m  ? for shortcuts\r\n";

const CLAUDE_WITH_STATIC_TIP: &[u8] = b"\
\x1b[?2004h\
\xe2\x9d\xaf Summarize the morning harbour checks.\r\n\
\r\n\
\xe2\x8f\xba All three morning harbour checks are recorded.\r\n\
\r\n\
\x1b[38;2;136;136;136m\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n\
\x1b[39m\xe2\x9d\xaf\xc2\xa0\x1b[2mTry \"refactor notes.txt\"\x1b[0m\r\n\
\x1b[38;2;136;136;136m\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n\
\x1b[39m  ? for shortcuts\r\n";

#[test]
fn space_fills_agent_prompt_suggestion_for_editing_without_writing_pty_and_enter_sends() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_WITH_SUGGESTION,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    let out = frame(&ctx, &mut app, Vec::new());

    assert!(
        find_text_rect(&out, SUGGESTION_TEXT).is_some(),
        "empty composer should display the agent's dim prompt suggestion as hint text"
    );
    assert!(
        find_text_rect(&out, SUGGESTION_HINT).is_some(),
        "action row should advertise Tab or Space while a suggestion is active"
    );

    // Plain Space on empty field fills the editable draft and writes zero PTY bytes.
    let out_after_space = frame(
        &ctx,
        &mut app,
        vec![key_press(Key::Space, Modifiers::NONE), Event::Text(" ".to_owned())],
    );
    assert!(
        take_writes(&writes).is_empty(),
        "accepting a suggestion with Space must never write directly to the PTY"
    );
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .map(|c| c.draft.text.as_str()),
        Some(SUGGESTION_TEXT)
    );
    assert!(
        find_text_rect(&out_after_space, SUGGESTION_HINT).is_none(),
        "once the draft is filled, the suggestion hint should return to the normal send hint"
    );

    // Subsequent Space and text edit the filled draft normally (never re-triggering replace).
    let _ = frame(
        &ctx,
        &mut app,
        vec![key_press(Key::Space, Modifiers::NONE), Event::Text(" now".to_owned())],
    );
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .map(|c| c.draft.text.as_str()),
        Some("Check the afternoon tide log now")
    );
    assert!(take_writes(&writes).is_empty());

    // Enter sends the edited draft through the normal submit path.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert_eq!(
        take_writes(&writes),
        vec![b"\x1b[200~Check the afternoon tide log now\x1b[201~".to_vec()]
    );
}

#[test]
fn tab_fills_suggestion_while_shift_tab_still_forwards_to_agent() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_WITH_SUGGESTION,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    let _ = frame(&ctx, &mut app, Vec::new());

    // Shift+Tab on empty field forwards Shift+Tab to the agent and does not fill the suggestion.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Tab, Modifiers::SHIFT)]);
    assert_eq!(take_writes(&writes), vec![b"\x1b[Z".to_vec()]);
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .map(|c| c.draft.text.as_str()),
        Some("")
    );

    // Plain Tab fills the suggestion into the draft with zero PTY writes and keeps focus.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Tab, Modifiers::NONE)]);
    assert!(take_writes(&writes).is_empty());
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .map(|c| c.draft.text.as_str()),
        Some(SUGGESTION_TEXT)
    );
    let text_edit_id = composer_text_edit_id(&format!("panel_{}", panel_id.0));
    assert!(
        ctx.memory(|mem| mem.has_focus(text_edit_id)),
        "Tab accept must keep keyboard focus in the composer field"
    );
}

#[test]
fn static_placeholder_and_working_state_do_not_activate_prompt_suggestion() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (static_id, static_writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_WITH_STATIC_TIP,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, static_id);
    let out = frame(&ctx, &mut app, Vec::new());

    assert!(
        find_text_rect(&out, "Message the agent").is_some(),
        "static Claude Code Try tips must fall back to the normal placeholder"
    );
    assert!(find_text_rect(&out, SUGGESTION_HINT).is_none());

    // Plain Space with no suggestion types a normal space and writes zero PTY bytes.
    let _ = frame(
        &ctx,
        &mut app,
        vec![key_press(Key::Space, Modifiers::NONE), Event::Text(" ".to_owned())],
    );
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&static_id)
            .map(|c| c.draft.text.as_str()),
        Some(" ")
    );
    assert!(take_writes(&static_writes).is_empty());

    // While Working, no suggestion hint appears even if a terminal row is dim.
    let (_temp2, ctx2, mut app2) = app_with_flag(true);
    let (working_id, _) = add_capturing_panel(
        &mut app2,
        PanelKind::Claude,
        WORKING_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx2, &mut app2, working_id);
    let working_out = frame(&ctx2, &mut app2, Vec::new());
    assert!(find_text_rect(&working_out, SUGGESTION_HINT).is_none());
}

#[test]
fn idle_composer_with_prompt_suggestion_requests_zero_repaints() {
    let (_temp, ctx, mut app) = quiet_conversation_app();
    let (panel_id, _writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_WITH_SUGGESTION,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    let mut clock = 1.0;
    wait_for_panels_settled(&ctx, &mut app, &[panel_id]);
    // Blur focus so caret-blink timer does not schedule periodic wakeups, then let layout settle.
    ctx.memory_mut(|mem| {
        if let Some(id) = mem.focused() {
            mem.surrender_focus(id);
        }
    });
    for _ in 0..3 {
        let _ = run_idle_step(&ctx, &mut app, &mut clock, true);
    }
    assert_idle_steps_quiet(
        &ctx,
        &mut app,
        &mut clock,
        true,
        5,
        Duration::from_secs(10),
        "prompt_suggestion_idle",
    );
}

#[test]
fn suggestion_is_drawn_in_each_frame_when_the_agent_writes_the_same_row_again() {
    let (_temp, ctx, mut app) = quiet_conversation_app();
    let (panel_id, _writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_WITH_SUGGESTION,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    wait_for_panels_settled(&ctx, &mut app, &[panel_id]);
    let out = frame(&ctx, &mut app, Vec::new());
    assert!(find_text_rect(&out, SUGGESTION_TEXT).is_some());

    let mut without = Vec::new();
    for write in 0..5 {
        // The footer row again, with no changed cell.
        app.board
            .panels
            .iter()
            .find(|panel| panel.id == panel_id)
            .and_then(horizon_core::Panel::terminal)
            .expect("terminal")
            .feed_static_bytes(b"\x1b[1A\r\x1b[39m  ? for shortcuts\r\n");
        let start = std::time::Instant::now();
        loop {
            let out = frame(&ctx, &mut app, Vec::new());
            if find_text_rect(&out, SUGGESTION_TEXT).is_some() {
                break;
            }
            let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            without.push((
                write,
                start.elapsed().as_millis(),
                delay.as_millis(),
                find_text_rect(&out, "Message the agent").is_some(),
            ));
            assert!(without.len() < 50, "the suggestion did not come back: {without:?}");
            std::thread::sleep(delay.min(Duration::from_secs(1)));
        }
        std::thread::sleep(Duration::from_millis(60));
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    assert!(
        without.is_empty(),
        "frames without the suggestion (write, ms, next repaint ms, placeholder drawn): {without:?}"
    );
}

#[test]
fn a_key_does_not_accept_a_suggestion_while_a_read_of_the_screen_is_pending() {
    for (key, typed) in [(Key::Space, " "), (Key::Tab, "\t")] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let (panel_id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            CLAUDE_WITH_SUGGESTION,
            [40.0, 40.0],
            [760.0, 560.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, panel_id);
        wait_for_panels_settled(&ctx, &mut app, &[panel_id]);
        let press = || vec![key_press(key, Modifiers::NONE), Event::Text(typed.to_owned())];
        let draft = |app: &crate::app::HorizonApp| {
            app.panel_render_caches.conversation_composers[&panel_id]
                .draft
                .text
                .clone()
        };

        app.board
            .panels
            .iter()
            .find(|panel| panel.id == panel_id)
            .and_then(horizon_core::Panel::terminal)
            .expect("terminal")
            .feed_static_bytes(b"\x1b[1A\r\x1b[39m  ? for shortcuts\r\n");
        let out = frame(&ctx, &mut app, press());
        assert_eq!(draft(&app), "", "{key:?} during the read changes nothing");
        assert!(find_text_rect(&out, SUGGESTION_TEXT).is_some());

        wait_for_panels_settled(&ctx, &mut app, &[panel_id]);
        let _ = frame(&ctx, &mut app, press());
        assert_eq!(draft(&app), SUGGESTION_TEXT, "{key:?} after the read");
        assert!(take_writes(&writes).is_empty());
    }
}

struct SyncedSuggestionFixture {
    home_ctx: egui::Context,
    home_app: crate::app::HorizonApp,
    away_ctx: egui::Context,
    away_app: crate::app::HorizonApp,
    away_panel_id: horizon_core::PanelId,
    input_log: std::path::PathBuf,
    initial_out: egui::FullOutput,
    _home_tmp: tempfile::TempDir,
    _away_tmp: tempfile::TempDir,
    _home_svc: std::sync::Arc<std::sync::Mutex<horizon_core::sync::SyncHomeService>>,
}

fn spawn_home_suggestion_panel(
    home_tmp: &tempfile::TempDir,
    home_ctx: &egui::Context,
    home_app: &mut crate::app::HorizonApp,
) -> std::path::PathBuf {
    use horizon_core::{Panel, PanelContent, PanelId, Terminal, TerminalSpawnOptions};

    let screen_path = home_tmp.path().join("claude_sugg.bin");
    let input_log = home_tmp.path().join("input.log");
    std::fs::write(&screen_path, CLAUDE_WITH_SUGGESTION).expect("write transcript");
    std::fs::write(&input_log, b"").expect("create input log");
    let home_term = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            format!(
                "stty -echo raw; cat '{}'; exec cat >> '{}'",
                screen_path.display(),
                input_log.display()
            ),
        ],
        cwd: Some(home_tmp.path().to_path_buf()),
        rows: 40,
        cols: 120,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 2_000,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn home PTY");
    let home_ws = home_app
        .board
        .active_workspace
        .unwrap_or_else(|| home_app.board.create_workspace("tide-pool"));
    let home_panel_id = PanelId(1);
    let mut home_panel = Panel::from_content(
        home_panel_id,
        home_ws,
        PanelKind::Claude,
        PanelContent::Terminal(home_term),
    );
    (home_panel.layout.position, home_panel.layout.size) = ([40.0, 40.0], [760.0, 560.0]);
    home_app.board.panels.push(home_panel);
    home_app
        .board
        .workspace_mut(home_ws)
        .expect("workspace")
        .add_panel(home_panel_id);
    home_app.board.focus(home_panel_id);
    let _ = wait_for_doc(home_ctx, home_app, home_panel_id);
    input_log
}

fn start_synced_suggestion_fixture() -> SyncedSuggestionFixture {
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use horizon_core::SyncMode;
    use horizon_core::sync::{
        RemoteConversationStatus, SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncPanelRef, SyncSubscriber,
        SyncSubscriberAuth, SyncSubscriberConfig,
    };

    let (home_tmp, home_ctx, mut home_app) = app_with_flag(true);
    let home_dir = home_tmp.path().join("sync-home");
    std::fs::create_dir_all(&home_dir).expect("create sync home dir");
    let mut home_cfg = SyncHomeConfig::new(home_dir, "node-home-sugg", "Home")
        .with_port(0)
        .with_tailnet_ips(Vec::new());
    (home_cfg.poll_interval, home_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    home_cfg.enable_conversation_sync = true;
    let home_svc = Arc::new(Mutex::new(
        SyncHomeService::start(home_cfg).expect("start loopback home service"),
    ));
    let (hub_url, pairing_code) = {
        let svc = home_svc.lock().expect("home lock");
        let code = svc.create_code(SyncDeviceRole::Full).expect("pairing code");
        (svc.loopback_ws_url(), code.code().to_owned())
    };

    home_app.template_config.sync.enabled = true;
    home_app.template_config.sync.mode = SyncMode::Home;
    home_app.sync.disable_home_tailscale_probe_for_test();
    home_app.attach_sync_home_service(Arc::clone(&home_svc));
    let input_log = spawn_home_suggestion_panel(&home_tmp, &home_ctx, &mut home_app);

    let (away_tmp, away_ctx, mut away_app) = app_with_flag(true);
    away_app.template_config.sync.mode = SyncMode::Away;
    let mut sub_cfg = SyncSubscriberConfig::new(
        &hub_url,
        SyncSubscriberAuth::pairing_code(&pairing_code),
        away_tmp.path().join("away.sqlite"),
        "dev-away-sugg",
        "Away",
        SyncDeviceRole::Full,
    );
    (sub_cfg.poll_interval, sub_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    sub_cfg.enable_conversation_sync = true;
    let sub = SyncSubscriber::start(sub_cfg).expect("start subscriber");
    let connect_deadline = Instant::now() + Duration::from_secs(5);
    while !sub.hub_supports_conversation() {
        assert!(Instant::now() < connect_deadline, "subscriber never connected");
        std::thread::sleep(Duration::from_millis(15));
    }
    let away_fp = away_app.template_config.sync_runtime_fingerprint();
    away_app.sync.set_test_subscriber_with_fp(sub, away_fp);

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut away_panel_id = None;
    let initial_out = loop {
        let _ = frame(&home_ctx, &mut home_app, Vec::new());
        let out = frame(&away_ctx, &mut away_app, Vec::new());
        if away_panel_id.is_none()
            && let Some((pid, ws_id)) = away_app
                .board
                .panels
                .iter()
                .find(|p| p.kind == PanelKind::Claude)
                .map(|p| (p.id, p.workspace_id))
        {
            away_app.board.active_workspace = Some(ws_id);
            away_app.board.focus(pid);
            if let Some((node_id, remote_id)) = away_app.sync.remote_panel_key(pid)
                && let Some(sub) = away_app.sync.subscriber()
            {
                sub.set_conversation_subscriptions(vec![SyncPanelRef {
                    node_id,
                    panel_id: remote_id,
                }]);
            }
            away_panel_id = Some(pid);
        }
        if let Some(pid) = away_panel_id
            && let Some((node_id, remote_id)) = away_app.sync.remote_panel_key(pid)
            && let Some(sub) = away_app.sync.subscriber()
            && sub.remote_conversation(&node_id, &remote_id).is_some_and(|snap| {
                matches!(snap.status, RemoteConversationStatus::Document(_))
                    && snap.prompt_suggestion.as_deref() == Some(SUGGESTION_TEXT)
            })
            && find_text_rect(&out, SUGGESTION_TEXT).is_some()
        {
            break out;
        }
        assert!(Instant::now() < deadline, "away mirror never received suggestion");
        std::thread::sleep(Duration::from_millis(20));
    };
    SyncedSuggestionFixture {
        home_ctx,
        home_app,
        away_ctx,
        away_app,
        away_panel_id: away_panel_id.expect("away panel"),
        input_log,
        initial_out,
        _home_tmp: home_tmp,
        _away_tmp: away_tmp,
        _home_svc: home_svc,
    }
}

#[test]
fn away_mirror_displays_and_accepts_home_prompt_suggestion_without_pty_writes() {
    let mut fx = start_synced_suggestion_fixture();
    let away_panel_id = fx.away_panel_id;

    assert!(
        find_text_rect(&fx.initial_out, SUGGESTION_HINT).is_some(),
        "away mirror composer should advertise Tab or Space while home suggestion is active"
    );

    // Plain Space on empty away composer fills the draft locally with zero PTY/wire writes.
    let out_after_space = frame(
        &fx.away_ctx,
        &mut fx.away_app,
        vec![key_press(Key::Space, Modifiers::NONE), Event::Text(" ".to_owned())],
    );
    assert_eq!(
        fx.away_app
            .panel_render_caches
            .conversation_composers
            .get(&away_panel_id)
            .map(|c| c.draft.text.as_str()),
        Some(SUGGESTION_TEXT)
    );
    assert!(find_text_rect(&out_after_space, SUGGESTION_HINT).is_none());

    // Clear the away draft and test plain Tab acceptance (still zero PTY/wire writes).
    fx.away_app
        .panel_render_caches
        .conversation_composers
        .get_mut(&away_panel_id)
        .expect("composer")
        .draft
        .text
        .clear();
    let _ = frame(&fx.away_ctx, &mut fx.away_app, Vec::new());
    let _ = frame(
        &fx.away_ctx,
        &mut fx.away_app,
        vec![key_press(Key::Tab, Modifiers::NONE)],
    );
    assert_eq!(
        fx.away_app
            .panel_render_caches
            .conversation_composers
            .get(&away_panel_id)
            .map(|c| c.draft.text.as_str()),
        Some(SUGGESTION_TEXT)
    );
    let text_edit_id = composer_text_edit_id(&format!("panel_{}", away_panel_id.0));
    assert!(
        fx.away_ctx.memory(|mem| mem.has_focus(text_edit_id)),
        "Tab accept on away mirror must keep keyboard focus in the composer field"
    );

    // Give sync transport time to flush anything if a bug had queued wire bytes.
    std::thread::sleep(Duration::from_millis(120));
    let _ = frame(&fx.home_ctx, &mut fx.home_app, Vec::new());
    let captured_input = std::fs::read(&fx.input_log).expect("read home input log");
    assert!(
        captured_input.is_empty(),
        "accepting a prompt suggestion via Space or Tab on an away mirror must send zero PTY/wire bytes, got {captured_input:?}"
    );
}
