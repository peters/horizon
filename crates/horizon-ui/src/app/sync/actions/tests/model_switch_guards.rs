use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use horizon_conversation::AgentInputField;
use horizon_core::sync::{
    AgentSettingsFile, SyncAgentModelCatalog, SyncAgentModelOption, SyncHomeConfig, SyncHomeService, SyncInputOutcome,
    SyncMirrorHandle, SyncPanelKind,
};
use horizon_core::{
    AgentStatus, MAX_CATALOG_LABEL_CHARS, ModelSwitchRefusal, Panel, PanelContent, PanelId, PanelKind,
    StopPromptRecovery, SyncMode, Terminal,
};

use super::super::model_switch::ModelSwitchJob;
use super::model_switch::{action, claude_sonnet_confirmation, codex_catalog};
use crate::app::HorizonApp;
use crate::app::test_support::test_app;

type CapturedWrites = Arc<Mutex<Vec<Vec<u8>>>>;

pub(super) const IDLE_CLAUDE_SCREEN: &[u8] = concat!(
    "\x1b[?2004h\x1b[3J\x1b[2J\x1b[H\x1b[39m● Previous reply\r\n\r\n",
    "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
    "\x1b[39m❯\u{00A0}\r\n",
    "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
    "\x1b[39m  ⏸ plan mode on (shift+tab to cycle)\r\n"
)
.as_bytes();

const WORKING_CLAUDE_SCREEN: &[u8] = concat!(
    "\x1b[?2004h\x1b[3J\x1b[2J\x1b[H\x1b[39m❯ Run the tide workspace tests.\r\n\r\n",
    "\x1b[38;2;153;153;153m✻ Thinking… (esc to interrupt)\x1b[39m\r\n\r\n",
    "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
    "\x1b[39m❯\u{00A0}\r\n",
    "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
    "\x1b[39m  ⏸ plan mode on (shift+tab to cycle)\r\n"
)
.as_bytes();

const CLAUDE_PERMISSION_SCREEN: &[u8] = concat!(
    "\x1b[?2004h\x1b[3J\x1b[2J\x1b[H",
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
    "Esc to cancel\r\n"
)
.as_bytes();

const UNKNOWN_PROMPT_SCREEN: &[u8] = concat!(
    "\x1b[?2004h\x1b[3J\x1b[2J\x1b[H",
    "\u{276f} Run the deploy script.\r\n\r\n",
    "\u{25cf} Waiting for approval.\r\n",
    "Proceed with deployment? [y/N]\r\n"
)
.as_bytes();

const FOREIGN_INPUT_CLAUDE_SCREEN: &[u8] = concat!(
    "\x1b[?2004h\x1b[3J\x1b[2J\x1b[H\x1b[39m● Previous reply\r\n\r\n",
    "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
    "\x1b[39m❯\u{00A0}typed directly in terminal\r\n",
    "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
    "\x1b[39m  ⏸ plan mode on (shift+tab to cycle)\r\n"
)
.as_bytes();

const CLAUDE_OVERLAY_FIXTURE: &str =
    include_str!("../../../../../../horizon-conversation/tests/fixtures/terminal/claude-status-overlay.txt");
const CLAUDE_QUESTION_FIXTURE: &str =
    include_str!("../../../../../../horizon-conversation/tests/fixtures/terminal/q4-two-questions.txt");
const CODEX_IDLE_FIXTURE: &str =
    include_str!("../../../../../../horizon-conversation/tests/fixtures/terminal/c18-codex.txt");
const CODEX_OVERLAY_FIXTURE: &str =
    include_str!("../../../../../../horizon-conversation/tests/fixtures/terminal/codex-model-picker-open.txt");

fn decode_fixture(raw: &str) -> Vec<u8> {
    let mut bytes = b"\x1b[?2004h\x1b[3J\x1b[2J\x1b[H".to_vec();
    bytes.extend_from_slice(
        raw.replace("\\x1b", "\x1b")
            .replace("\\x20", " ")
            .replace('\n', "\r\n")
            .as_bytes(),
    );
    bytes
}

fn decode_codex_idle() -> Vec<u8> {
    let idle = CODEX_IDLE_FIXTURE.replace("• Working (4s • esc to interrupt)\n", "");
    decode_fixture(&idle)
}

pub(super) fn claude_catalog() -> SyncAgentModelCatalog {
    SyncAgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Claude as i32,
        models: vec![SyncAgentModelOption {
            id: "sonnet".into(),
            label: "Sonnet".into(),
            efforts: vec!["low".into(), "high".into()],
            default_effort: "high".into(),
            ..SyncAgentModelOption::default()
        }],
        fetched_at_ms: 1,
    }
}

pub(super) fn add_capturing_home_panel(
    app: &mut HorizonApp,
    kind: PanelKind,
    replay: &[u8],
) -> (PanelId, String, CapturedWrites, SyncMirrorHandle) {
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("Agents"));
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
    let panel = Panel::from_content(panel_id, ws, kind, PanelContent::Terminal(terminal));
    let local_id = panel.local_id.clone();
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    (panel_id, local_id, writes, handle)
}

fn take_writes(writes: &CapturedWrites) -> Vec<u8> {
    std::mem::take(&mut *writes.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
        .into_iter()
        .flatten()
        .collect()
}

fn wait_for_panel_conversation(
    app: &mut HorizonApp,
    panel_id: PanelId,
    label: &str,
    mut ready: impl FnMut(&horizon_core::ConversationSource) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut clock = Instant::now();
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        let panel = app.board.panel_mut(panel_id).expect("panel");
        let _ = panel.conversation_mut().poll();
        if ready(panel.conversation()) {
            return;
        }
        if let Some(delay) = panel.conversation().next_rebuild_delay(clock) {
            clock += delay.max(Duration::from_millis(1));
        }
        panel.update_conversation_at(&app.conversation_worker, true, true, clock);
        std::thread::yield_now();
    }
}

fn feed_and_wait(
    app: &mut HorizonApp,
    panel_id: PanelId,
    bytes: &[u8],
    label: &str,
    ready: impl FnMut(&horizon_core::ConversationSource) -> bool,
) {
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(bytes);
    wait_for_panel_conversation(app, panel_id, label, ready);
}

fn assert_remote_refusal_zero_bytes(
    app: &mut HorizonApp,
    local_id: &str,
    model_id: &str,
    effort: &str,
    writes: &CapturedWrites,
    expected: ModelSwitchRefusal,
    case: &str,
) {
    let result = app.start_model_switch("away-1", 10, &action(local_id, model_id, effort));
    let expected_msg = expected.message();
    assert!(
        expected_msg.chars().count() <= MAX_CATALOG_LABEL_CHARS,
        "{case}: refusal message must fit within MAX_LABEL_CHARS"
    );
    assert_eq!(
        result,
        Some((SyncInputOutcome::Refused, expected_msg.to_owned())),
        "{case}: unexpected remote refusal outcome or detail"
    );
    assert!(
        take_writes(writes).is_empty(),
        "{case}: refused remote SetAgentModel must write zero PTY bytes"
    );
}

fn assert_claude_card_and_overlay_refusals(
    app: &mut HorizonApp,
    claude_id: PanelId,
    claude_local: &str,
    writes: &CapturedWrites,
) {
    feed_and_wait(app, claude_id, WORKING_CLAUDE_SCREEN, "working claude", |c| {
        c.current().is_some_and(|d| {
            d.status
                .as_ref()
                .is_some_and(horizon_conversation::StatusLine::is_active_work)
        })
    });
    assert_remote_refusal_zero_bytes(
        app,
        claude_local,
        "sonnet",
        "high",
        writes,
        ModelSwitchRefusal::AgentBusy,
        "working live status",
    );

    feed_and_wait(
        app,
        claude_id,
        CLAUDE_PERMISSION_SCREEN,
        "parsed permission prompt",
        |c| {
            c.current().is_some_and(|d| {
                d.permission_prompt
                    .as_ref()
                    .is_some_and(|p| p.kind != horizon_conversation::PermissionPromptKind::Unknown)
            })
        },
    );
    assert_remote_refusal_zero_bytes(
        app,
        claude_local,
        "sonnet",
        "high",
        writes,
        ModelSwitchRefusal::PermissionOpen,
        "parsed permission prompt",
    );

    feed_and_wait(app, claude_id, UNKNOWN_PROMPT_SCREEN, "unknown prompt", |c| {
        c.current().is_some_and(|d| {
            d.permission_prompt
                .as_ref()
                .is_some_and(|p| p.kind == horizon_conversation::PermissionPromptKind::Unknown)
        })
    });
    assert_remote_refusal_zero_bytes(
        app,
        claude_local,
        "sonnet",
        "high",
        writes,
        ModelSwitchRefusal::UnknownPromptOpen,
        "unknown prompt",
    );

    let overlay_bytes = decode_fixture(CLAUDE_OVERLAY_FIXTURE);
    feed_and_wait(app, claude_id, &overlay_bytes, "agent overlay", |c| {
        c.current().is_some_and(|d| {
            d.permission_prompt
                .as_ref()
                .is_some_and(|p| p.kind == horizon_conversation::PermissionPromptKind::AgentOverlay)
        })
    });
    assert_remote_refusal_zero_bytes(
        app,
        claude_local,
        "sonnet",
        "high",
        writes,
        ModelSwitchRefusal::OverlayOpen,
        "agent overlay open",
    );

    let question_bytes = decode_fixture(CLAUDE_QUESTION_FIXTURE);
    feed_and_wait(app, claude_id, &question_bytes, "question card", |c| {
        horizon_core::active_question(c.current().as_deref()).is_some()
    });
    assert_remote_refusal_zero_bytes(
        app,
        claude_local,
        "sonnet",
        "high",
        writes,
        ModelSwitchRefusal::QuestionOpen,
        "question card open",
    );
}

fn assert_claude_input_and_terminal_refusals(
    app: &mut HorizonApp,
    claude_id: PanelId,
    claude_local: &str,
    writes: &CapturedWrites,
    handle: &SyncMirrorHandle,
) {
    feed_and_wait(
        app,
        claude_id,
        FOREIGN_INPUT_CLAUDE_SCREEN,
        "non-empty terminal input field",
        |c| c.current().is_some() && c.input_field().is_non_empty(),
    );
    assert_remote_refusal_zero_bytes(
        app,
        claude_local,
        "sonnet",
        "high",
        writes,
        ModelSwitchRefusal::TerminalInputNotEmpty,
        "terminal input field not empty",
    );

    feed_and_wait(app, claude_id, IDLE_CLAUDE_SCREEN, "idle before stop clear", |c| {
        c.current().is_some() && !c.input_field().is_non_empty()
    });
    let mut recovery = StopPromptRecovery::new();
    let now = Instant::now();
    recovery.note_composer_submit("pending prompt".into(), None);
    recovery.note_interrupt(now);
    let _ = recovery.observe(
        now,
        &AgentInputField::NonEmpty {
            text: "pending prompt".into(),
            line_count: 1,
        },
    );
    assert!(recovery.is_clearing());
    app.stop_prompt_recoveries.insert(claude_id, recovery);
    assert_remote_refusal_zero_bytes(
        app,
        claude_local,
        "sonnet",
        "high",
        writes,
        ModelSwitchRefusal::StopClearInProgress,
        "stop-restore clear running",
    );
    app.stop_prompt_recoveries.remove(&claude_id);

    app.board
        .panel(claude_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(b"\x1b[?1049h");
    assert_remote_refusal_zero_bytes(
        app,
        claude_local,
        "sonnet",
        "high",
        writes,
        ModelSwitchRefusal::AlternateScreenActive,
        "alternate screen active",
    );
    app.board
        .panel(claude_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(b"\x1b[?1049l");

    handle.set_exited(true);
    let _ = app.board.process_output();
    assert_remote_refusal_zero_bytes(
        app,
        claude_local,
        "sonnet",
        "high",
        writes,
        ModelSwitchRefusal::AgentExited,
        "agent exited",
    );
    handle.set_exited(false);
    let _ = app.board.process_output();
}

#[test]
fn sync_remote_model_switch_refuses_every_blocked_state_with_zero_pty_bytes() {
    let (_tmp, mut app) = test_app();
    app.sync.test_agent_catalogs = vec![claude_catalog(), codex_catalog()];

    let (claude_id, claude_local, writes, handle) =
        add_capturing_home_panel(&mut app, PanelKind::Claude, IDLE_CLAUDE_SCREEN);
    wait_for_panel_conversation(&mut app, claude_id, "idle claude", |c| c.current().is_some());

    assert_claude_card_and_overlay_refusals(&mut app, claude_id, &claude_local, &writes);
    assert_claude_input_and_terminal_refusals(&mut app, claude_id, &claude_local, &writes, &handle);

    assert_remote_refusal_zero_bytes(
        &mut app,
        &claude_local,
        "no-such-model",
        "high",
        &writes,
        ModelSwitchRefusal::UnknownModel,
        "unknown model",
    );
    assert_remote_refusal_zero_bytes(
        &mut app,
        &claude_local,
        "sonnet",
        "ultra",
        &writes,
        ModelSwitchRefusal::UnknownEffort,
        "unknown effort",
    );

    let (_, opencode_local, opencode_writes, _) = add_capturing_home_panel(&mut app, PanelKind::OpenCode, b"ready\r\n");
    assert_remote_refusal_zero_bytes(
        &mut app,
        &opencode_local,
        "sonnet",
        "high",
        &opencode_writes,
        ModelSwitchRefusal::UnsupportedAgent,
        "unsupported agent kind",
    );
    let (_, shell_local, shell_writes, _) = add_capturing_home_panel(&mut app, PanelKind::Shell, b"$ ");
    assert_remote_refusal_zero_bytes(
        &mut app,
        &shell_local,
        "sonnet",
        "high",
        &shell_writes,
        ModelSwitchRefusal::UnsupportedAgent,
        "non-agent shell panel",
    );

    assert!(app.sync.model_switches.is_empty());
}

fn start_codex_remote_switch_to_pause(app: &mut HorizonApp, local_id: &str, writes: &CapturedWrites, t0: Instant) {
    assert!(
        app.start_model_switch("away-1", 21, &action(local_id, "gpt-test", "high"))
            .is_none(),
        "idle codex panel must accept remote SetAgentModel"
    );
    assert!(app.step_model_switches(t0).is_empty());
    assert_eq!(take_writes(writes), b"\x15/model gpt-test --reasoning=high");
}

fn assert_mid_step_refusal(
    app: &mut HorizonApp,
    writes: &CapturedWrites,
    at: Instant,
    expected: ModelSwitchRefusal,
    case: &str,
) {
    let finished = app.step_model_switches(at);
    assert_eq!(
        finished,
        vec![(
            "away-1".to_owned(),
            21,
            SyncInputOutcome::Refused,
            expected.message().to_owned()
        )],
        "{case}: unexpected mid-step outcome"
    );
    assert!(
        take_writes(writes).is_empty(),
        "{case}: mid-step refusal must write zero further PTY bytes"
    );
}

#[test]
fn sync_remote_model_switch_stops_between_steps_on_state_change_with_zero_further_bytes() {
    let (_tmp, mut app) = test_app();
    app.sync.test_agent_catalogs = vec![codex_catalog()];
    let codex_idle = decode_codex_idle();
    let (codex_id, codex_local, writes, handle) = add_capturing_home_panel(&mut app, PanelKind::Codex, &codex_idle);
    wait_for_panel_conversation(&mut app, codex_id, "idle codex", |c| c.current().is_some());
    let t0 = Instant::now();

    // 1. Working during pause before Enter (also checks SwitchInFlight refusal with zero extra bytes).
    start_codex_remote_switch_to_pause(&mut app, &codex_local, &writes, t0);
    assert_remote_refusal_zero_bytes(
        &mut app,
        &codex_local,
        "gpt-test",
        "low",
        &writes,
        ModelSwitchRefusal::SwitchInFlight,
        "switch already in flight",
    );
    app.board
        .panel_mut(codex_id)
        .expect("panel")
        .set_agent_status(AgentStatus::Working);
    assert_mid_step_refusal(
        &mut app,
        &writes,
        t0 + Duration::from_millis(1_100),
        ModelSwitchRefusal::AgentBusy,
        "working between steps",
    );
    app.board
        .panel_mut(codex_id)
        .expect("panel")
        .set_agent_status(AgentStatus::Idle);

    // 2. Agent overlay opens during pause before Enter.
    let t1 = t0 + Duration::from_secs(5);
    start_codex_remote_switch_to_pause(&mut app, &codex_local, &writes, t1);
    let codex_overlay = decode_fixture(CODEX_OVERLAY_FIXTURE);
    feed_and_wait(&mut app, codex_id, &codex_overlay, "codex overlay", |c| {
        c.current().is_some_and(|d| {
            d.permission_prompt
                .as_ref()
                .is_some_and(|p| p.kind == horizon_conversation::PermissionPromptKind::AgentOverlay)
        })
    });
    assert_mid_step_refusal(
        &mut app,
        &writes,
        t1 + Duration::from_millis(1_100),
        ModelSwitchRefusal::OverlayOpen,
        "overlay between steps",
    );
    feed_and_wait(&mut app, codex_id, &codex_idle, "codex back to idle", |c| {
        c.current().is_some_and(|d| d.permission_prompt.is_none())
    });

    // 3. Alternate screen starts during pause before Enter.
    let t2 = t1 + Duration::from_secs(5);
    start_codex_remote_switch_to_pause(&mut app, &codex_local, &writes, t2);
    app.board
        .panel(codex_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(b"\x1b[?1049h");
    assert_mid_step_refusal(
        &mut app,
        &writes,
        t2 + Duration::from_millis(1_100),
        ModelSwitchRefusal::AlternateScreenActive,
        "alternate screen between steps",
    );
    app.board
        .panel(codex_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(b"\x1b[?1049l");

    // 4. Stop cancels an in-flight remote switch before Enter with zero further bytes.
    let t3 = t2 + Duration::from_secs(5);
    start_codex_remote_switch_to_pause(&mut app, &codex_local, &writes, t3);
    app.cancel_model_switch_for_panel(codex_id, t3);
    assert!(app.sync.model_switches.is_empty());
    assert!(app.step_model_switches(t3 + Duration::from_millis(1_100)).is_empty());
    assert!(
        take_writes(&writes).is_empty(),
        "cancelled remote switch must write zero further PTY bytes"
    );

    // 5. Agent exits during pause before Enter.
    let t4 = t3 + Duration::from_secs(5);
    start_codex_remote_switch_to_pause(&mut app, &codex_local, &writes, t4);
    handle.set_exited(true);
    let _ = app.board.process_output();
    assert_mid_step_refusal(
        &mut app,
        &writes,
        t4 + Duration::from_millis(1_100),
        ModelSwitchRefusal::AgentExited,
        "exited between steps",
    );
}

#[test]
fn sync_remote_model_switch_confirmation_step_refuses_blocked_state_and_restores_settings() {
    let (tmp, mut app) = test_app();
    let switch_question_on_alt_screen = concat!(
        "\x1b[?1049h",
        "  Switch model?\r\n",
        "  \u{276f} 1. Yes, switch to Sonnet 5.5\r\n",
        "    2. No, go back\r\n"
    )
    .as_bytes();
    let (claude_id, _, claude_writes, _) =
        add_capturing_home_panel(&mut app, PanelKind::Claude, switch_question_on_alt_screen);
    let settings_path = tmp.path().join("claude-settings.json");
    let original = "{\n  \"model\": \"opus\"\n}\n";
    std::fs::write(&settings_path, original).expect("write settings");
    let saved = AgentSettingsFile::new(settings_path.clone(), &["model"])
        .capture()
        .expect("capture");
    std::fs::write(&settings_path, "{\"model\": \"sonnet\"}").expect("simulate agent save");
    app.sync.model_switches = vec![ModelSwitchJob::confirming_for_test(
        claude_id,
        saved,
        claude_sonnet_confirmation(),
        Instant::now() + Duration::from_secs(8),
    )];

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut confirm_finished = Vec::new();
    while confirm_finished.is_empty() && Instant::now() < deadline {
        confirm_finished = app.step_model_switches(Instant::now());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        confirm_finished,
        vec![(
            "away-1".to_owned(),
            1,
            SyncInputOutcome::Refused,
            ModelSwitchRefusal::AlternateScreenActive.message().to_owned()
        )]
    );
    assert!(
        take_writes(&claude_writes).is_empty(),
        "blocked confirmation step must write zero bytes"
    );
    assert_eq!(
        std::fs::read_to_string(&settings_path).expect("read restored settings"),
        original
    );
}

#[test]
fn sync_remote_model_switch_allowed_idle_panel_switches_and_confirms() {
    let (_tmp, mut app) = test_app();
    app.sync.test_agent_catalogs = vec![codex_catalog()];
    let codex_idle = decode_codex_idle();
    let (codex_id, codex_local, writes, _) = add_capturing_home_panel(&mut app, PanelKind::Codex, &codex_idle);
    wait_for_panel_conversation(&mut app, codex_id, "idle codex", |c| c.current().is_some());

    let t0 = Instant::now();
    assert!(
        app.start_model_switch("away-1", 42, &action(&codex_local, "gpt-test", "high"))
            .is_none()
    );
    assert!(app.step_model_switches(t0).is_empty());
    assert_eq!(take_writes(&writes), b"\x15/model gpt-test --reasoning=high");

    assert!(app.step_model_switches(t0 + Duration::from_millis(1_100)).is_empty());
    assert_eq!(take_writes(&writes), b"\r");

    app.board
        .panel(codex_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(b"Model changed to gpt-test high for this session only\r\n");
    let finished = app.step_model_switches(t0 + Duration::from_millis(1_200));
    assert_eq!(
        finished,
        vec![("away-1".to_owned(), 42, SyncInputOutcome::Delivered, String::new())]
    );
    assert!(app.sync.model_switches.is_empty());
}

#[test]
fn sync_remote_model_switch_succeeds_while_home_service_lock_is_contended() {
    let (tmp, mut app) = test_app();
    let home_dir = tmp.path().join("sync-home");
    std::fs::create_dir_all(&home_dir).expect("create sync home dir");
    let home_cfg = SyncHomeConfig::new(home_dir, "node-remote-model-lock", "Home")
        .with_port(0)
        .with_tailnet_ips(Vec::new())
        .with_static_agent_models(vec![codex_catalog()]);
    let home = Arc::new(Mutex::new(
        SyncHomeService::start(home_cfg).expect("start loopback home service"),
    ));
    app.template_config.sync.enabled = true;
    app.template_config.sync.mode = SyncMode::Home;
    app.sync.disable_home_tailscale_probe_for_test();
    app.attach_sync_home_service(Arc::clone(&home));
    assert!(app.sync.test_agent_catalogs.is_empty());

    let codex_idle = decode_codex_idle();
    let (codex_id, codex_local, writes, _) = add_capturing_home_panel(&mut app, PanelKind::Codex, &codex_idle);
    wait_for_panel_conversation(&mut app, codex_id, "idle codex", |c| c.current().is_some());

    let (claude_id, claude_local, claude_writes, _) =
        add_capturing_home_panel(&mut app, PanelKind::Claude, IDLE_CLAUDE_SCREEN);
    wait_for_panel_conversation(&mut app, claude_id, "idle claude", |c| c.current().is_some());

    let (acquired_tx, acquired_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let holder_home = Arc::clone(&home);
    let holder = std::thread::spawn(move || {
        let _guard = holder_home.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = acquired_tx.send(());
        let _ = release_rx.recv_timeout(Duration::from_secs(10));
    });
    acquired_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("holder thread acquired home mutex");

    let started = Instant::now();
    let contended = home.try_lock().is_err();
    let codex_result = app.start_model_switch("away-1", 55, &action(&codex_local, "gpt-test", "high"));
    // Only the Codex catalog was seeded; Claude must not inherit Codex's catalog.
    let claude_result = app.start_model_switch("away-1", 56, &action(&claude_local, "gpt-test", "high"));
    let elapsed = started.elapsed();

    let _ = release_tx.send(());
    holder.join().expect("holder thread joined");

    assert!(
        contended,
        "home service mutex must be contended during start_model_switch"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "remote SetAgentModel start must not block on home service mutex ({elapsed:?})"
    );
    assert!(
        codex_result.is_none(),
        "remote SetAgentModel must not be refused during home-lock contention: {codex_result:?}"
    );
    assert_eq!(
        claude_result,
        Some((
            SyncInputOutcome::Refused,
            ModelSwitchRefusal::UnknownModel.message().to_owned()
        )),
        "home catalog reader must never serve a catalog for the wrong agent kind"
    );
    assert!(take_writes(&claude_writes).is_empty());

    let t0 = Instant::now();
    assert!(app.step_model_switches(t0).is_empty());
    assert_eq!(take_writes(&writes), b"\x15/model gpt-test --reasoning=high");

    assert!(app.step_model_switches(t0 + Duration::from_millis(1_100)).is_empty());
    assert_eq!(take_writes(&writes), b"\r");

    app.board
        .panel(codex_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(b"Model changed to gpt-test high for this session only\r\n");
    let finished = app.step_model_switches(t0 + Duration::from_millis(1_200));
    assert_eq!(
        finished,
        vec![("away-1".to_owned(), 55, SyncInputOutcome::Delivered, String::new())]
    );
    assert!(app.sync.model_switches.is_empty());

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
    assert_eq!(app.sync.agent_model_catalog(SyncPanelKind::Codex), None);
}

fn away_model_summary(board_rev: u64, agent_model: &str, agent_effort: &str) -> horizon_core::sync::SyncBoardSummary {
    use horizon_core::sync::{SyncBoardSummary, SyncNodeSummary, SyncPanelSummary, SyncWorkspaceSummary};
    SyncBoardSummary {
        store_id: "s1".into(),
        board_rev,
        nodes: vec![SyncNodeSummary {
            node_id: "home-desk".into(),
            display_name: "home-desk".into(),
            online: true,
            ..SyncNodeSummary::default()
        }],
        workspaces: vec![SyncWorkspaceSummary {
            node_id: "home-desk".into(),
            workspace_id: "w1".into(),
            name: "Tide Pool".into(),
            sort_order: 0,
            ..SyncWorkspaceSummary::default()
        }],
        panels: vec![SyncPanelSummary {
            node_id: "home-desk".into(),
            workspace_id: "w1".into(),
            panel_id: "p1".into(),
            name: "Claude Code".into(),
            kind: SyncPanelKind::Claude as i32,
            position_x: 20.0,
            position_y: 20.0,
            width: 720.0,
            height: 520.0,
            agent_model: agent_model.into(),
            agent_effort: agent_effort.into(),
            ..SyncPanelSummary::default()
        }],
        agent_models: vec![SyncAgentModelCatalog {
            node_id: "home-desk".into(),
            kind: SyncPanelKind::Claude as i32,
            fetched_at_ms: 1,
            models: vec![
                SyncAgentModelOption {
                    id: "claude-opus-5-5".into(),
                    label: "Opus 5.5".into(),
                    efforts: vec!["low".into(), "medium".into(), "high".into()],
                    default_effort: "medium".into(),
                    ..SyncAgentModelOption::default()
                },
                SyncAgentModelOption {
                    id: "claude-sonnet-5-5".into(),
                    label: "Sonnet 5.5".into(),
                    efforts: vec!["low".into(), "medium".into(), "high".into()],
                    default_effort: "medium".into(),
                    ..SyncAgentModelOption::default()
                },
            ],
        }],
        ..SyncBoardSummary::default()
    }
}

#[test]
fn away_panel_uses_home_catalog_and_retains_last_known_model() {
    use horizon_core::sync::SyncDeviceRole;

    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(super::mk_sub(&tmp, "away-model-picker.db", SyncDeviceRole::Full));

    let sum1 = away_model_summary(1, "claude-opus-5-5", "high");
    let _ = app
        .sync
        .reconcile(&app.template_config, &sum1, &mut app.board, &app.output_wake);
    app.sync.cached_summary = Some(sum1);
    let away_pid = app.board.panels.last().expect("mirror panel").id;

    assert_eq!(
        app.sync
            .remote_agent_model_catalog("home-desk", SyncPanelKind::Claude)
            .expect("remote catalog")
            .models
            .len(),
        2
    );
    let model1 = app.sync.remote_model_in_use(away_pid).expect("remote model_in_use");
    assert_eq!(model1.model, "claude-opus-5-5");
    assert_eq!(model1.effort, "high");

    // Subsequent summary without agent_model retains the last known model on the mirror panel.
    let sum2 = away_model_summary(2, "", "");
    let _ = app
        .sync
        .reconcile(&app.template_config, &sum2, &mut app.board, &app.output_wake);
    app.sync.cached_summary = Some(sum2);
    let model2 = app
        .sync
        .remote_model_in_use(away_pid)
        .expect("retained remote model_in_use");
    assert_eq!(model2.model, "claude-opus-5-5");
}

#[test]
fn away_panel_model_switch_refuses_offline_and_reconciles_outcomes() {
    use horizon_conversation::AgentKind;
    use horizon_core::sync::{SyncDeviceRole, SyncInputRecord};
    use horizon_core::{ModelChangeState, PanelAgentState};

    let ctx = egui::Context::default();
    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(super::mk_sub(&tmp, "away-model-switch.db", SyncDeviceRole::Full));

    let sum1 = away_model_summary(1, "claude-opus-5-5", "high");
    let _ = app
        .sync
        .reconcile(&app.template_config, &sum1, &mut app.board, &app.output_wake);
    app.sync.cached_summary = Some(sum1);
    let away_pid = app.board.panels.last().expect("mirror panel").id;

    // Stub subscriber is offline so home_node_reachable is false; verify guard refuses cleanly.
    let now = Instant::now();
    app.execute_remote_select_model_action(
        &ctx,
        away_pid,
        "home-desk",
        "p1",
        AgentKind::Claude,
        PanelAgentState::WaitingForInput,
        "claude-sonnet-5-5",
        "medium",
        None,
        now,
    );
    assert!(matches!(
        app.sync.local_model_changes.get(&away_pid),
        Some(ModelChangeState::Failed { .. })
    ));
    assert!(
        app.sync.pub_sub.1.as_ref().expect("sub").input_records().is_empty(),
        "offline away device must refuse with zero board actions sent"
    );

    // Reconciling a settled Delivered outcome transitions Pending -> Done, and Refused -> Failed.
    app.sync.away_model_switches.insert(
        away_pid,
        super::super::PendingAwayModelSwitch {
            input_seq: 42,
            model_id: "claude-sonnet-5-5".into(),
            effort: "medium".into(),
        },
    );
    app.sync.local_model_changes.insert(
        away_pid,
        ModelChangeState::Pending {
            model_id: "claude-sonnet-5-5".into(),
            effort: "medium".into(),
        },
    );
    let delivered = SyncInputRecord {
        input_seq: 42,
        outcome: Some(SyncInputOutcome::Delivered),
        ..SyncInputRecord::default()
    };
    assert!(app.reconcile_away_model_switches(&[delivered], now + Duration::from_secs(1)));
    assert!(matches!(
        app.sync.local_model_changes.get(&away_pid),
        Some(ModelChangeState::Done { model_id, effort, .. })
            if model_id == "claude-sonnet-5-5" && effort == "medium"
    ));

    app.sync.away_model_switches.insert(
        away_pid,
        super::super::PendingAwayModelSwitch {
            input_seq: 43,
            model_id: "claude-opus-5-5".into(),
            effort: "high".into(),
        },
    );
    let refused = SyncInputRecord {
        input_seq: 43,
        outcome: Some(SyncInputOutcome::Refused),
        detail: "agent busy on home".into(),
        ..SyncInputRecord::default()
    };
    assert!(app.reconcile_away_model_switches(&[refused], now + Duration::from_secs(2)));
    assert!(matches!(
        app.sync.local_model_changes.get(&away_pid),
        Some(ModelChangeState::Failed { detail, .. }) if detail == "agent busy on home"
    ));
}
