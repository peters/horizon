use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers};
use horizon_conversation::{AgentKind, ComposerError, PROMPT_SUBMIT_ENTER_DELAY};
use horizon_core::sync::{
    SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncPanelRef, SyncSubscriber, SyncSubscriberAuth,
    SyncSubscriberConfig,
};
use horizon_core::{
    AgentProcessLife, AgentStatus, LiveInputLine, Panel, PanelAgentState, PanelContent, PanelId, PanelKind, SyncMode,
    Terminal, TerminalSpawnOptions,
};

use super::super::super::HorizonApp;
use super::{add_capturing_panel, app_with_flag, collect_texts, frame, take_writes, wait_for_doc};
use crate::terminal_widget::set_test_stop_guard_now;

const CLAUDE_DONE_WITH_BACKGROUND_SHELL: &[u8] = b"\
\x1b[?2004h\
\x1b[38;5;246m\x1b[48;5;237m\xe2\x9d\xaf \x1b[38;5;231mStart sleep 40 in background for tide-pool\x1b[39m\r\n\
\x1b[49m\x1b[38;5;114m\xe2\x97\x8f\x1b[39m \x1b[1mBash\x1b[0m(sleep 40)\r\n\
\x1b[38;5;246m  \xe2\x8e\xbf \xc2\xa0Running in the background (\xe2\x86\x93 to manage)\x1b[39m\r\n\
\x1b[38;5;231m\xe2\x97\x8f\x1b[39m started\r\n\
\x1b[38;5;246m\xe2\x9c\xbb\x1b[39m \x1b[38;5;246mCooked for 14m 0s \xc2\xb7 done 6:49 AM \xc2\xb7 1 shell still running\x1b[39m\r\n\
\x1b[38;5;244m\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\x1b[39m\r\n\
\xe2\x9d\xaf\xc2\xa0\r\n\
\x1b[38;5;244m\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\x1b[39m\r\n\
  \x1b[38;5;220m\xe2\x8f\xb5\xe2\x8f\xb5 auto mode on\x1b[38;5;246m \xc2\xb7\x1b[39m \x1b[38;5;44m1 shell\x1b[38;5;246m \xc2\xb7 \xe2\x86\x93 to manage\x1b[39m\r\n";

fn key_event(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

/// The program of the home panel shows each file that a test puts at [`NEXT_SCREEN`]. It takes the file away before
/// it shows it, because a test can put the next one there as soon as the terminal has the text. All that the home
/// types stays in [`TYPED_INPUT`].
const SHOW_NEXT_SCREENS: &str = "for _ in $(seq 1500); do if [ -f next-screen ]; then \
     mv next-screen shown-screen; cat shown-screen; fi; sleep 0.02; done";
const NEXT_SCREEN: &str = "next-screen";
const TYPED_INPUT: &str = "typed-input";

fn spawn_home_claude_panel(home_tmp: &tempfile::TempDir, home_ctx: &egui::Context, home_app: &mut HorizonApp) {
    let transcript_path = home_tmp.path().join("claude_bg.bin");
    std::fs::write(&transcript_path, CLAUDE_DONE_WITH_BACKGROUND_SHELL).expect("write transcript");
    let home_term = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            format!(
                "stty -echo -icanon -icrnl; cat < /dev/tty > {TYPED_INPUT} & cat '{}'; {SHOW_NEXT_SCREENS}",
                transcript_path.display()
            ),
        ],
        cwd: Some(home_tmp.path().to_path_buf()),
        rows: 40,
        cols: 120,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 4_000,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: true,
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
    home_panel.layout.position = [20.0, 20.0];
    home_panel.layout.size = [680.0, 640.0];
    home_app.board.panels.push(home_panel);
    home_app
        .board
        .workspace_mut(home_ws)
        .expect("workspace")
        .add_panel(home_panel_id);
    home_app.board.focus(home_panel_id);
    let _ = wait_for_doc(home_ctx, home_app, home_panel_id);
}

fn pump_until_remote_bg_doc(
    home_ctx: &egui::Context,
    home_app: &mut HorizonApp,
    away_ctx: &egui::Context,
    away_app: &mut HorizonApp,
) -> PanelId {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut away_panel_id = None;
    while Instant::now() < deadline {
        let _ = frame(home_ctx, home_app, Vec::new());
        let _ = frame(away_ctx, away_app, Vec::new());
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
                matches!(
                    snap.status,
                    horizon_core::sync::RemoteConversationStatus::Document(ref doc)
                        if doc.status.as_ref().is_some_and(|s| s.text.contains("1 shell still running"))
                )
            })
        {
            return pid;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("away panel never received synced conversation document");
}

#[test]
fn local_claude_done_with_background_shell_is_idle_has_no_refusal_and_accepts_send() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let t0 = Instant::now();
    set_test_stop_guard_now(&ctx, Some(t0));

    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_DONE_WITH_BACKGROUND_SHELL,
        [20.0, 20.0],
        [680.0, 640.0],
    );
    let out = wait_for_doc(&ctx, &mut app, panel_id);

    app.board
        .panel_mut(panel_id)
        .expect("panel")
        .set_agent_status(AgentStatus::Working);
    assert_eq!(
        app.live_panel_agent_state(panel_id, t0),
        Some(PanelAgentState::WaitingForInput),
        "completed turn with background shell must be WaitingForInput"
    );

    let busy_msg = ComposerError::AgentBusy.to_string();
    let texts = collect_texts(&out);
    assert!(
        texts.iter().all(|(t, _)| t != &busy_msg),
        "empty composer must not show busy refusal: {texts:?}"
    );
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer");
    assert_eq!(composer.submit_error(), None);

    let _ = frame(&ctx, &mut app, vec![Event::Text("Continue tide-pool".to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_event(Key::Enter, Modifiers::NONE)]);
    let first_writes = take_writes(&writes);
    assert!(
        first_writes
            .iter()
            .any(|bytes| String::from_utf8_lossy(bytes).contains("Continue tide-pool")),
        "expected prompt bytes to be written while background shell runs, got {first_writes:?}"
    );

    app.poll_delayed_composer_writes_at(&ctx, t0 + PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(20));
    let delayed_writes = take_writes(&writes);
    assert!(
        delayed_writes.iter().any(|bytes| bytes == b"\r"),
        "expected delayed Enter to be written, got {delayed_writes:?}"
    );
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .and_then(|c| c.submit_error()),
        None
    );
}

/// A home application with one Claude panel, and an away application that mirrors it with the conversation
/// document of the home. The home has the panel files off.
pub(super) struct SyncedAway {
    pub(super) home_ctx: egui::Context,
    pub(super) home_app: HorizonApp,
    pub(super) away_tmp: tempfile::TempDir,
    pub(super) away_ctx: egui::Context,
    pub(super) away_app: HorizonApp,
    pub(super) away_panel_id: PanelId,
    pub(super) t0: Instant,
    home_tmp: tempfile::TempDir,
    pub(super) home_svc: Arc<Mutex<SyncHomeService>>,
}

impl SyncedAway {
    /// From now on the text of a message and its Enter are two inputs, as for a home of an earlier version. A new
    /// connection ends this.
    pub(super) fn use_two_inputs(&self) {
        let subscriber = self.away_app.sync.subscriber().expect("subscriber");
        subscriber.use_two_inputs_for_tests();
    }

    /// Each byte that the program of the home panel got.
    pub(super) fn typed_at_home(&self) -> String {
        std::fs::read_to_string(self.home_tmp.path().join(TYPED_INPUT)).unwrap_or_default()
    }

    /// Let the program of the home panel paint `screen`, and wait until the home terminal shows `text`.
    /// The home can tell the away device about the screen before this returns.
    pub(super) fn show_at_home(&self, screen: &[u8], text: &str) {
        let written = self.home_tmp.path().join("written-screen");
        std::fs::write(&written, screen).expect("write screen");
        std::fs::rename(&written, self.home_tmp.path().join(NEXT_SCREEN)).expect("show screen");
        let terminal = self.home_terminal();
        let until = Instant::now() + Duration::from_secs(5);
        while !terminal.last_lines_text(40).contains(text) {
            assert!(Instant::now() < until, "the home terminal never showed {text:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub(super) fn home_terminal(&self) -> &Terminal {
        let panel = self.home_app.board.panel(PanelId(1));
        panel.and_then(|panel| panel.terminal()).expect("home terminal")
    }

    /// The home terminal as it is now. Take this before the send of a message, for [`Self::home_typed_since`].
    pub(super) fn home_line(&self) -> LiveInputLine {
        let terminal = self.home_terminal().sync_handle();
        LiveInputLine::read(AgentKind::Claude, AgentProcessLife::Alive, &terminal)
    }

    /// Whether the home typed something after `line`. Its program shows only the screens of the test, so nothing else
    /// changes the terminal between two of them.
    pub(super) fn home_typed_since(&self, line: &LiveInputLine) -> bool {
        !line.is_current(&self.home_terminal().sync_handle())
    }
}

pub(super) fn synced_away_claude_panel() -> SyncedAway {
    synced_away_claude_panel_via(|url| url)
}

/// `route` gives the address through which the away device reaches the home.
pub(super) fn synced_away_claude_panel_via(route: impl FnOnce(String) -> String) -> SyncedAway {
    let (home_tmp, home_ctx, mut home_app) = app_with_flag(true);
    let home_dir = home_tmp.path().join("sync-home");
    std::fs::create_dir_all(&home_dir).expect("create sync home dir");
    let mut home_cfg = SyncHomeConfig::new(home_dir, "node-home-bg", "Home")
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
        (route(svc.loopback_ws_url()), code.code().to_owned())
    };

    home_app.template_config.sync.enabled = true;
    home_app.template_config.sync.mode = SyncMode::Home;
    home_app.sync.disable_home_tailscale_probe_for_test();
    home_app.attach_sync_home_service(Arc::clone(&home_svc));
    spawn_home_claude_panel(&home_tmp, &home_ctx, &mut home_app);

    let (away_tmp, away_ctx, mut away_app) = app_with_flag(true);
    away_app.template_config.sync.mode = SyncMode::Away;
    let t0 = Instant::now();
    set_test_stop_guard_now(&away_ctx, Some(t0));
    let mut sub_cfg = SyncSubscriberConfig::new(
        &hub_url,
        SyncSubscriberAuth::pairing_code(&pairing_code),
        away_tmp.path().join("away.sqlite"),
        "dev-away-bg",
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

    let away_panel_id = pump_until_remote_bg_doc(&home_ctx, &mut home_app, &away_ctx, &mut away_app);
    SyncedAway {
        home_ctx,
        home_app,
        away_tmp,
        away_ctx,
        away_app,
        away_panel_id,
        t0,
        home_tmp,
        home_svc,
    }
}

#[test]
fn away_panel_done_with_background_shell_derives_idle_from_remote_doc_and_sends() {
    let mut synced = synced_away_claude_panel();
    let (away_ctx, away_panel_id, t0) = (synced.away_ctx.clone(), synced.away_panel_id, synced.t0);
    let away_app = &mut synced.away_app;
    {
        let panel = away_app.board.panel_mut(away_panel_id).expect("away panel");
        assert!(panel.conversation().current().is_none());
        panel.set_agent_status(AgentStatus::Working);
    }
    assert_eq!(
        away_app.live_panel_agent_state(away_panel_id, t0),
        Some(PanelAgentState::WaitingForInput),
        "away panel with completed-turn status must be WaitingForInput even with stale Working flag"
    );

    away_app.board.focus(away_panel_id);
    let out = frame(&away_ctx, away_app, Vec::new());
    let busy_msg = ComposerError::AgentBusy.to_string();
    assert!(collect_texts(&out).iter().all(|(t, _)| t != &busy_msg));
    assert_eq!(
        away_app
            .panel_render_caches
            .conversation_composers
            .get(&away_panel_id)
            .and_then(|c| c.submit_error()),
        None
    );

    let _ = frame(&away_ctx, away_app, vec![Event::Text("Continue from away".to_owned())]);
    let _ = frame(&away_ctx, away_app, vec![key_event(Key::Enter, Modifiers::NONE)]);
    away_app.poll_delayed_composer_writes_at(&away_ctx, t0 + PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(20));
    assert_eq!(
        away_app
            .panel_render_caches
            .conversation_composers
            .get(&away_panel_id)
            .and_then(|c| c.submit_error()),
        None,
        "away panel delayed Enter must not abort with AgentBusy"
    );
}
