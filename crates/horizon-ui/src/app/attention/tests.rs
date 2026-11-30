use std::io::Write;
use std::time::{Duration, Instant};

use horizon_core::agent_work::{HookInput, TurnLedger, TurnState, WorkStore};
use horizon_core::{Attention, PanelId, PanelKind, PanelOptions, Waiting};

use crate::app::test_support::{
    raw_input, run_app_frame, run_app_frame_with_input, test_app, test_app_with_config_and_startup,
};
use crate::test_egui::DiscardTextures;

const PATIENCE: Duration = Duration::from_secs(30);

fn agent_panel(app: &mut crate::app::HorizonApp, workspace: horizon_core::WorkspaceId, name: &str) -> PanelId {
    app.board
        .create_panel(
            PanelOptions {
                name: Some(name.to_owned()),
                kind: PanelKind::Claude,
                command: Some("sleep".to_owned()),
                args: vec!["30".to_owned()],
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("panel")
}

fn wake() -> egui::Context {
    egui::Context::default()
}

fn local_id(app: &crate::app::HorizonApp, panel: PanelId) -> String {
    app.board.panel(panel).expect("panel").local_id.clone()
}

fn ledger(state: TurnState, updated_at_millis: i64) -> TurnLedger {
    let mut ledger = TurnLedger::default();
    ledger.session_id = "session".into();
    ledger.prompt_id = Some("prompt".into());
    ledger.state = state;
    ledger.updated_at_millis = updated_at_millis;
    ledger
}

#[test]
fn ledger_reads_update_panel_attention_and_unchanged_reads_request_no_repaint() {
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &horizon_core::Config::default(),
        horizon_core::StartupDecision::Ephemeral {
            runtime_state: Box::new(horizon_core::RuntimeState::default()),
        },
    );
    let workspace = app.board.create_workspace("a");
    let panel = agent_panel(&mut app, workspace, "Fix the sync");
    let local = local_id(&app, panel);
    let now = horizon_core::current_unix_millis();
    app.board.focused = None;

    let working = ledger(TurnState::Working, now - 2);
    assert!(app.apply_attention_values(vec![(panel, local.clone(), Some(working.clone()))], &ctx));
    assert_eq!(app.panel_attention(&local), Attention::Working);
    assert!(!app.apply_attention_values(vec![(panel, local.clone(), Some(working))], &ctx));
    assert!(app.apply_attention_values(
        vec![(panel, local.clone(), Some(ledger(TurnState::Finished, now - 1)))],
        &ctx
    ));
    assert_eq!(app.panel_attention(&local), Attention::Done);
}

#[test]
fn mark_unread_on_focused_panel_survives_periodic_reads_and_clears_on_row_click() {
    let (_temp, mut app) = test_app();
    let workspace = app.board.create_workspace("a");
    let panel = agent_panel(&mut app, workspace, "Fix the sync");
    let local = local_id(&app, panel);
    let now = horizon_core::current_unix_millis();
    app.board.focused = Some(panel);

    let finished = ledger(TurnState::Finished, now - 10);
    app.apply_attention_values(vec![(panel, local.clone(), Some(finished.clone()))], &wake());
    assert_eq!(app.panel_attention(&local), Attention::Idle);

    app.mark_panel_unread(panel);
    assert_eq!(app.panel_attention(&local), Attention::Done);

    // Passive periodic poll while still focused must NOT wipe out Mark as unread.
    app.apply_attention_values(vec![(panel, local.clone(), Some(finished))], &wake());
    assert_eq!(app.panel_attention(&local), Attention::Done);

    app.note_panel_attention_look(panel);
    assert_eq!(app.panel_attention(&local), Attention::Idle);
}

#[test]
fn open_question_persists_across_look_until_answered() {
    let (_temp, mut app) = test_app();
    let workspace = app.board.create_workspace("a");
    let panel = agent_panel(&mut app, workspace, "Fix the sync");
    let local = local_id(&app, panel);
    let now = horizon_core::current_unix_millis();
    app.apply_attention_values(
        vec![(panel, local.clone(), Some(ledger(TurnState::Blocked, now)))],
        &wake(),
    );
    assert_eq!(app.panel_attention(&local), Attention::NeedsYou);
    app.note_panel_attention_look(panel);
    assert_eq!(app.panel_attention(&local), Attention::NeedsYou);
}

#[test]
fn workspace_rows_report_heaviest_attention_and_waiting_counts() {
    let (_temp, mut app) = test_app();
    let workspace = app.board.create_workspace("a");
    let quiet = agent_panel(&mut app, workspace, "Read the code");
    let asking = agent_panel(&mut app, workspace, "Fix the sync");
    let finished = agent_panel(&mut app, workspace, "Write the docs");
    let now = horizon_core::current_unix_millis();
    app.board.focused = Some(quiet);
    for (panel, states) in [
        (quiet, vec![TurnState::Working]),
        (asking, vec![TurnState::Blocked]),
        (finished, vec![TurnState::Working, TurnState::Finished]),
    ] {
        let local = local_id(&app, panel);
        let count = i64::try_from(states.len()).expect("states");
        for (index, state) in states.into_iter().enumerate() {
            let at = now - count + i64::try_from(index).expect("index");
            app.apply_attention_values(vec![(panel, local.clone(), Some(ledger(state, at)))], &wake());
        }
    }
    let rows = app.read_sidebar_rows();
    let row = rows.get(&workspace).expect("row");
    assert_eq!(row.attention, Attention::NeedsYou);
    assert_eq!(row.waiting, Waiting { needs_you: 1, done: 1 });
    assert_eq!(row.facts(), "3 panels");
}

#[test]
fn jump_visits_needs_you_then_done_across_workspaces_and_shows_quiet_notice_when_empty() {
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &horizon_core::Config::default(),
        horizon_core::StartupDecision::Ephemeral {
            runtime_state: Box::new(horizon_core::RuntimeState::default()),
        },
    );
    let first_workspace = app.board.create_workspace("first");
    let second_workspace = app.board.create_workspace("second");
    let done = agent_panel(&mut app, first_workspace, "Write the docs");
    let asking = agent_panel(&mut app, second_workspace, "Fix the sync");
    let now = horizon_core::current_unix_millis();
    app.board.focused = None;

    app.apply_attention_values(
        vec![(done, local_id(&app, done), Some(ledger(TurnState::Working, now - 4)))],
        &wake(),
    );
    app.apply_attention_values(
        vec![
            (done, local_id(&app, done), Some(ledger(TurnState::Finished, now - 3))),
            (
                asking,
                local_id(&app, asking),
                Some(ledger(TurnState::Blocked, now - 1)),
            ),
        ],
        &wake(),
    );

    app.go_to_next_attention(&ctx);
    assert_eq!(app.board.focused, Some(asking));
    assert_eq!(app.board.active_workspace, Some(second_workspace));

    // Next press advances past the open question to the Done panel and clears Done.
    app.go_to_next_attention(&ctx);
    assert_eq!(app.board.focused, Some(done));
    assert_eq!(app.board.active_workspace, Some(first_workspace));
    assert_eq!(app.panel_attention(&local_id(&app, done)), Attention::Idle);

    // Clear the open question and verify quiet notice when no agent waits.
    app.apply_attention_values(
        vec![(asking, local_id(&app, asking), Some(ledger(TurnState::Working, now)))],
        &wake(),
    );
    app.board.focused = None;
    app.go_to_next_attention(&ctx);
    assert_eq!(app.attention.active_notice(Instant::now()), Some(super::NOBODY_WAITS));
    assert_eq!(app.board.focused, None);
}

fn shortcut_press(binding: horizon_core::ShortcutBinding) -> egui::Event {
    let key = match binding.key {
        horizon_core::ShortcutKey::Letter(letter) => egui::Key::from_name(&letter.to_string()).expect("letter key"),
        other => panic!("expected letter shortcut, got {other:?}"),
    };
    egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers {
            alt: binding.modifiers.alt(),
            ctrl: binding.modifiers.ctrl(),
            shift: binding.modifiers.shift(),
            mac_cmd: binding.modifiers.mac_cmd(),
            command: binding.modifiers.command(),
        },
    }
}

#[test]
fn jump_shortcut_consumes_its_chord_before_terminal_input() {
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &horizon_core::Config::default(),
        horizon_core::StartupDecision::Ephemeral {
            runtime_state: Box::new(horizon_core::RuntimeState::default()),
        },
    );
    let here = app.board.create_workspace("here");
    let there = app.board.create_workspace("there");
    let first = agent_panel(&mut app, here, "Notes");
    let asking = agent_panel(&mut app, there, "Fix the sync");
    let now = horizon_core::current_unix_millis();
    app.apply_attention_values(
        vec![(
            asking,
            local_id(&app, asking),
            Some(ledger(TurnState::Blocked, now - 1)),
        )],
        &wake(),
    );
    app.board.focused = Some(first);
    app.board.active_workspace = Some(here);

    let mut input = raw_input([1400.0, 900.0], None);
    input.focused = true;
    input.events.push(shortcut_press(app.shortcuts.next_attention));
    input.events.push(egui::Event::Text("G".to_owned()));
    run_app_frame_with_input(&ctx, &mut app, input);

    assert_eq!(app.board.focused, Some(asking));
    let leftover: Vec<_> = ctx.input(|state| {
        state
            .events
            .iter()
            .filter(|event| matches!(event, egui::Event::Key { pressed: true, .. } | egui::Event::Text(_)))
            .cloned()
            .collect()
    });
    assert!(
        leftover.is_empty(),
        "shortcut chord must not reach terminal: {leftover:?}"
    );
}

#[test]
fn closing_a_panel_removes_its_work_record_off_the_ui_thread() {
    let (temp, ctx, mut app) = test_app_with_config_and_startup(
        &horizon_core::Config::default(),
        horizon_core::StartupDecision::Ephemeral {
            runtime_state: Box::new(horizon_core::RuntimeState::default()),
        },
    );
    let workspace = app.board.create_workspace("a");
    let panel = agent_panel(&mut app, workspace, "Fix the sync");
    let local = local_id(&app, panel);
    let store = WorkStore::new(app.session_store.home().root());
    store
        .register_owner(&local, PanelKind::Claude, "owner", Some("session"), temp.path())
        .expect("register launch");
    assert!(store.read_report(&local).expect("read").is_some());

    run_app_frame(&ctx, &mut app);
    app.close_panel(panel);
    run_app_frame(&ctx, &mut app);

    let deadline = Instant::now() + PATIENCE;
    while store.read_report(&local).expect("read").is_some() {
        assert!(Instant::now() < deadline, "closed panel record was not removed");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(app.panel_attention(&local), Attention::Idle);
}

#[test]
fn a_blocked_ledger_read_never_stalls_refresh_attention_and_applies_when_released() {
    let (temp, ctx, mut app) = test_app_with_config_and_startup(
        &horizon_core::Config::default(),
        horizon_core::StartupDecision::Ephemeral {
            runtime_state: Box::new(horizon_core::RuntimeState::default()),
        },
    );
    let workspace = app.board.create_workspace("a");
    let panel = agent_panel(&mut app, workspace, "Fix the sync");
    let local = local_id(&app, panel);
    app.board.focused = None;

    let root = app.session_store.home().root().to_path_buf();
    let store = WorkStore::new(&root);
    let transcript = temp.path().join("transcript.jsonl");
    std::fs::write(&transcript, "{}\n").expect("transcript");
    store
        .register_owner(&local, PanelKind::Claude, "owner", Some("session"), temp.path())
        .expect("register launch");
    for (event_name, tool_id, at) in [
        ("UserPromptSubmit", None, 10_i64),
        ("PermissionRequest", Some("ask-1"), 20_i64),
    ] {
        let input: HookInput = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "prompt-1",
            "hook_event_name": event_name,
            "tool_use_id": tool_id,
            "cwd": temp.path(),
            "transcript_path": transcript,
        }))
        .expect("hook input");
        store
            .apply_hook(&local, PanelKind::Claude, "owner", &input, at)
            .expect("apply hook");
    }

    let work_dir = root.join("agent-work");
    let record_file = std::fs::read_dir(&work_dir)
        .expect("agent-work dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .expect("record json");
    let record_bytes = std::fs::read(&record_file).expect("record bytes");
    std::fs::remove_file(&record_file).expect("remove record file");
    let status = std::process::Command::new("mkfifo")
        .arg(&record_file)
        .status()
        .expect("mkfifo runs");
    assert!(status.success(), "mkfifo must succeed");

    let (signal_tx, signal_rx) = std::sync::mpsc::channel::<()>();
    let fifo_path = record_file.clone();
    let releaser = std::thread::spawn(move || {
        let _ = signal_rx.recv_timeout(Duration::from_secs(10));
        if let Ok(mut writer) = std::fs::OpenOptions::new().write(true).open(&fifo_path) {
            let _ = writer.write_all(&record_bytes);
        }
    });

    let started = Instant::now();
    app.refresh_attention(&ctx);
    let elapsed = started.elapsed();

    let _ = signal_tx.send(());
    assert!(
        elapsed < Duration::from_secs(2),
        "UI refresh_attention must not wait on blocked ledger I/O (took {elapsed:?})"
    );
    assert!(app.attention.reads(), "worker read is in flight");
    assert_eq!(app.panel_attention(&local), Attention::Idle, "result not applied yet");

    releaser.join().expect("releaser finishes");

    let deadline = Instant::now() + PATIENCE;
    while app.panel_attention(&local) != Attention::NeedsYou {
        assert!(Instant::now() < deadline, "released ledger read must apply NeedsYou");
        app.apply_attention_reads(&ctx);
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = std::fs::remove_file(&record_file);
}

#[test]
fn background_worker_poll_publishes_hook_changes_without_ui_frames() {
    let (temp, ctx, mut app) = test_app_with_config_and_startup(
        &horizon_core::Config::default(),
        horizon_core::StartupDecision::Ephemeral {
            runtime_state: Box::new(horizon_core::RuntimeState::default()),
        },
    );
    let workspace = app.board.create_workspace("a");
    let panel = agent_panel(&mut app, workspace, "Fix the sync");
    let local = local_id(&app, panel);
    app.board.focused = None;

    let store = WorkStore::new(app.session_store.home().root());
    let transcript = temp.path().join("transcript.jsonl");
    std::fs::write(&transcript, "{}\n").expect("transcript");
    store
        .register_owner(&local, PanelKind::Claude, "owner", Some("session"), temp.path())
        .expect("register launch");

    // Register the panel list once, then stop running refresh_attention so only
    // the worker's 500ms background poll can discover the hook update on disk.
    app.refresh_attention(&ctx);
    let initial_deadline = Instant::now() + PATIENCE;
    while app.attention.reads() {
        assert!(Instant::now() < initial_deadline, "initial watch read must complete");
        app.apply_attention_reads(&ctx);
        std::thread::sleep(Duration::from_millis(10));
    }

    for (event_name, at) in [("UserPromptSubmit", 100_i64), ("Stop", 200_i64)] {
        let input: HookInput = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "prompt-1",
            "hook_event_name": event_name,
            "cwd": temp.path(),
            "transcript_path": transcript,
        }))
        .expect("hook input");
        store
            .apply_hook(&local, PanelKind::Claude, "owner", &input, at)
            .expect("apply hook");
    }

    let deadline = Instant::now() + PATIENCE;
    while app.panel_attention(&local) != Attention::Done {
        assert!(Instant::now() < deadline, "background poll must publish Done");
        app.apply_attention_reads(&ctx);
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn exiting_codex_panel_within_settle_window_clears_pending_settle_without_repaint_loop() {
    let (temp, ctx, mut app) = test_app_with_config_and_startup(
        &horizon_core::Config::default(),
        horizon_core::StartupDecision::Ephemeral {
            runtime_state: Box::new(horizon_core::RuntimeState::default()),
        },
    );
    let spin_gate = temp.path().join("spin");
    let plain_gate = temp.path().join("plain");
    let exit_gate = temp.path().join("exit");
    let script = temp.path().join("codex-exit.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '\\033]0;repo\\007'\nwhile [ ! -f '{}' ]; do sleep 0.01; done\nprintf '\\033]0;\\342\\240\\213 repo\\007'\nwhile [ ! -f '{}' ]; do sleep 0.01; done\nprintf '\\033]0;repo\\007'\nwhile [ ! -f '{}' ]; do sleep 0.01; done\n",
            spin_gate.display(),
            plain_gate.display(),
            exit_gate.display(),
        ),
    )
    .expect("script");

    let workspace = app.board.create_workspace("a");
    let codex = app
        .board
        .create_panel(
            PanelOptions {
                name: Some("Codex".to_owned()),
                kind: PanelKind::Codex,
                command: Some("/bin/sh".to_owned()),
                args: vec![script.display().to_string()],
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("codex panel");
    let local = local_id(&app, codex);
    app.board.focused = Some(codex);

    let wait_title = |app: &mut crate::app::HorizonApp, expected: &str| {
        let deadline = Instant::now() + PATIENCE;
        while app.board.panel(codex).expect("panel").terminal_title != expected {
            assert!(Instant::now() < deadline, "timed out waiting for title {expected:?}");
            let _ = app.board.process_output();
            std::thread::sleep(Duration::from_millis(10));
        }
    };

    wait_title(&mut app, "repo");
    app.refresh_attention(&ctx);

    std::fs::write(&spin_gate, b"1").expect("spin gate");
    wait_title(&mut app, "\u{280b} repo");
    app.refresh_attention(&ctx);
    assert_eq!(app.panel_attention(&local), Attention::Working);

    std::fs::write(&plain_gate, b"1").expect("plain gate");
    wait_title(&mut app, "repo");
    app.refresh_attention(&ctx);
    assert!(
        app.attention.has_pending_settle(),
        "plain title during open turn arms settle timer"
    );

    // Child exits immediately (< 400ms settle window).
    std::fs::write(&exit_gate, b"1").expect("exit gate");
    let exit_deadline = Instant::now() + PATIENCE;
    while !app.board.panel(codex).expect("panel").child_exited() {
        assert!(Instant::now() < exit_deadline, "timed out waiting for child exit");
        let _ = app.board.process_output();
        std::thread::sleep(Duration::from_millis(10));
    }

    app.refresh_attention(&ctx);
    assert!(
        !app.attention.has_pending_settle(),
        "child exit must clear pending settle immediately"
    );
    assert_eq!(app.panel_attention(&local), Attention::Idle);

    // Subsequent idle frames must settle to no scheduled 400ms repaint loop.
    let idle_ctx = egui::Context::default();
    let mut repaint_delay = Duration::ZERO;
    for _ in 0..8 {
        let output = idle_ctx
            .run_ui(egui::RawInput::default(), |_ui| {
                app.refresh_attention(&idle_ctx);
            })
            .discard_textures();
        repaint_delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        if !repaint_delay.is_zero() {
            break;
        }
    }
    assert!(
        repaint_delay > Duration::from_secs(10),
        "exited Codex panel must not schedule 400ms repaints (got {repaint_delay:?})"
    );
}
