use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use horizon_conversation::{AgentInputField, AgentKind, ComposerAction, ComposerError};

use crate::panel::conversation::{
    AgentProcessLife, ComposerLastSendResult, ComposerWriteOutcome, ConversationFallback, ConversationSource,
    ConversationWorker, ModelPickerRequest, ModelSwitchDecision, ModelSwitchInput, ModelSwitchRefusal, PanelAgentState,
    RemoteTerminalInputKind, decide_model_switch, derive_agent_state, plan_composer_action, plan_composer_messages,
    plan_panel_submit, validate_remote_raw_bytes,
};
use crate::terminal::TerminalSpawnOptions;
use crate::{
    Board, Panel, PanelContent, PanelId, PanelKind, PanelOptions, SyncPlaceholderState, Terminal, WorkspaceId,
    prepare_panel_start,
};

fn spawn_shell(script: &str) -> Terminal {
    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), script.to_owned()],
        cwd: Some(std::env::temp_dir()),
        rows: 24,
        cols: 80,
        cell_width: 8,
        cell_height: 17,
        scrollback_limit: 1000,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn shell terminal")
}

#[test]
fn process_life_covers_unstarted_waiting_placeholder_and_failed_start() {
    let worker = ConversationWorker::new();
    let now = Instant::now();

    // 1. Fresh ConversationSource before any observation -> NotStarted (never Ended).
    let fresh = ConversationSource::new(PanelId(1), PanelKind::Claude);
    assert_eq!(fresh.process_life(), AgentProcessLife::NotStarted);
    let fresh_state = derive_agent_state(None, fresh.process_life(), false);
    assert_eq!(fresh_state, PanelAgentState::Starting);
    assert_eq!(fresh_state.composer_placeholder(None), "Starting the agent");
    assert!(
        !fresh_state
            .composer_placeholder(None)
            .to_ascii_lowercase()
            .contains("ended")
    );

    // 2. Waiting / restoring panel queued for background start -> NotStarted.
    let mut board = Board::new();
    let ws = board.create_workspace("tide-pool");
    let waiting_opts = PanelOptions {
        kind: PanelKind::Claude,
        command: Some("/bin/true".to_owned()),
        cwd: Some(std::env::temp_dir()),
        ..PanelOptions::default()
    };
    let panel_id = board
        .create_panel_waiting(waiting_opts, ws)
        .expect("create waiting panel");
    assert_eq!(board.take_pending_starts().len(), 1);
    {
        let panel = board.panel_mut(panel_id).expect("waiting panel");
        assert!(panel.terminal().is_some_and(Terminal::is_starting_placeholder));
        panel.update_conversation_at(&worker, true, true, now);
        assert_eq!(panel.conversation().process_life(), AgentProcessLife::NotStarted);
        assert_eq!(
            derive_agent_state(None, panel.conversation().process_life(), false),
            PanelAgentState::Starting
        );
    }

    // 3. SyncPlaceholder panel (content.terminal() is None) -> stays NotStarted.
    let mut sync_placeholder = Panel::from_content(
        PanelId(99),
        WorkspaceId(1),
        PanelKind::Claude,
        PanelContent::SyncPlaceholder(SyncPlaceholderState::new("Claude Code")),
    );
    assert!(sync_placeholder.terminal().is_none());
    sync_placeholder.update_conversation_at(&worker, true, true, now);
    assert_eq!(
        sync_placeholder.conversation().process_life(),
        AgentProcessLife::NotStarted
    );
    assert_eq!(
        derive_agent_state(None, sync_placeholder.conversation().process_life(), false),
        PanelAgentState::Starting
    );

    // 4. Start failure -> shows existing error path in Terminal view (NoConversationForm),
    //    not Conversation view with "This agent ended.".
    let mut fail_board = Board::new();
    let fail_ws = fail_board.create_workspace("tide-pool");
    let fail_id = fail_board
        .create_panel_waiting(
            PanelOptions {
                kind: PanelKind::Claude,
                command: Some("/bin/true".to_owned()),
                cwd: Some(std::env::temp_dir()),
                ..PanelOptions::default()
            },
            fail_ws,
        )
        .expect("create waiting panel for failure");
    assert!(fail_board.fail_panel_start(fail_id, "simulated start failure"));
    {
        let panel = fail_board.panel_mut(fail_id).expect("failed panel");
        panel.update_conversation_at(&worker, true, true, now);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let _ = panel.conversation_mut().poll();
            if panel.conversation().fallback_reason() == Some(ConversationFallback::NoConversationForm) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            panel.conversation().fallback_reason(),
            Some(ConversationFallback::NoConversationForm),
            "failed start must fall back to Terminal view showing its own error text"
        );
        assert!(panel.conversation().current().is_none());
    }
}

#[test]
fn process_life_covers_real_exit_and_restart() {
    let worker = ConversationWorker::new();
    let now = Instant::now();

    // 5. Real PTY exit -> Ended.
    let mut exit_term = spawn_shell("exit 0");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !exit_term.child_exited() && Instant::now() < deadline {
        exit_term.process_events();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(exit_term.child_exited(), "short-lived process must exit");
    let mut exited_source = ConversationSource::new(PanelId(5), PanelKind::Claude);
    exited_source.update_at(&exit_term, &worker, true, true, now);
    assert_eq!(exited_source.process_life(), AgentProcessLife::Ended);
    assert_eq!(
        derive_agent_state(None, exited_source.process_life(), false),
        PanelAgentState::Exited
    );
    assert_eq!(PanelAgentState::Exited.composer_placeholder(None), "This agent ended.");

    // 6. Restart transitions through NotStarted (waiting placeholder) and back to Alive.
    let mut restart_board = Board::new();
    let restart_ws = restart_board.create_workspace("tide-pool");
    let restart_id = restart_board
        .create_panel_waiting(
            PanelOptions {
                kind: PanelKind::Claude,
                command: Some("/bin/sh".to_owned()),
                args: vec!["-c".to_owned(), "sleep 30".to_owned()],
                cwd: Some(std::env::temp_dir()),
                ..PanelOptions::default()
            },
            restart_ws,
        )
        .expect("create restart panel");
    let req = restart_board
        .take_pending_starts()
        .into_iter()
        .next()
        .expect("start req");
    let cancel = AtomicBool::new(false);
    let started = prepare_panel_start(req, &cancel);
    assert!(restart_board.apply_panel_start(restart_id, started));
    {
        let panel = restart_board.panel_mut(restart_id).expect("started panel");
        panel.update_conversation_at(&worker, true, true, now);
        assert_eq!(panel.conversation().process_life(), AgentProcessLife::Alive);
    }
    let restart_req = restart_board
        .begin_panel_restart_presynced(restart_id)
        .expect("begin restart");
    assert!(restart_req.is_some());
    {
        let panel = restart_board.panel_mut(restart_id).expect("restarting panel");
        panel.conversation_mut().reset(Some(&worker));
        panel.update_conversation_at(&worker, true, true, now);
        assert_eq!(
            panel.conversation().process_life(),
            AgentProcessLife::NotStarted,
            "restarting panel must go through NotStarted, never Ended"
        );
    }
}

#[test]
fn not_started_refuses_send_and_model_switch_with_typed_starting_error() {
    let state = PanelAgentState::Starting;
    assert_eq!(state.send_blocked_error(), Some(ComposerError::AgentStarting));
    assert_eq!(
        plan_panel_submit("hello", &[], state, true),
        Err(ComposerError::AgentStarting)
    );
    assert_eq!(
        plan_composer_action(
            &ComposerAction::Submit {
                text: "hello".to_owned(),
                attachments: Vec::new(),
            },
            AgentKind::Claude,
            state,
            true,
        ),
        ComposerWriteOutcome::Refused(ComposerError::AgentStarting)
    );
    assert_eq!(
        validate_remote_raw_bytes(state, RemoteTerminalInputKind::ComposerSubmit),
        Err(ComposerError::AgentStarting)
    );
    assert_eq!(
        decide_model_switch(&ModelSwitchInput {
            kind: AgentKind::Claude,
            state,
            card_open: false,
            draft_present: true,
            request: ModelPickerRequest {
                catalog: None,
                model_id: "claude-opus-5-5",
                effort: "",
                current_model_id: None,
                current_effort: None,
                switch_in_flight: false,
                input_field: &AgentInputField::Empty,
                clearing_stopped_prompt: false,
            },
        }),
        ModelSwitchDecision::Refuse {
            reason: ModelSwitchRefusal::AgentStarting,
            preserve_draft: true,
        }
    );

    let msgs = plan_composer_messages(state, None, false, ComposerLastSendResult::None);
    assert_eq!(msgs.placeholder, "Starting the agent");
    assert!(!msgs.show_inline_refusal);
    assert_eq!(msgs.card_notice, None);
    assert_eq!(msgs.action_row_hint, None);
    assert!(!msgs.placeholder.to_ascii_lowercase().contains("ended"));
}

#[test]
fn sync_terminal_handle_process_life_distinguishes_starting_live_and_ended() {
    let starting = Terminal::new_starting(24, 80, 1000, false, b"Starting panel...\r\n");
    assert_eq!(starting.sync_handle().process_life(), AgentProcessLife::NotStarted);

    let live = spawn_shell("sleep 30");
    assert_eq!(live.sync_handle().process_life(), AgentProcessLife::Alive);

    let ended = Terminal::new_static(24, 80, 1000, false, b"error", true);
    assert_eq!(ended.sync_handle().process_life(), AgentProcessLife::Ended);
}
