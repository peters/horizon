use std::time::{Duration, Instant};

use horizon_core::sync::{
    AgentSettingsFile, Confirmation, SyncAgentModelCatalog, SyncAgentModelOption, SyncInputOutcome, SyncPanelKind,
    SyncSetAgentModelAction,
};
use horizon_core::{PanelKind, PanelOptions};

use super::super::model_switch::ModelSwitchJob;
use crate::app::test_support::test_app;

fn codex_catalog() -> SyncAgentModelCatalog {
    SyncAgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Codex as i32,
        models: vec![SyncAgentModelOption {
            id: "gpt-test".into(),
            label: "GPT Test".into(),
            efforts: vec!["low".into(), "high".into()],
            ..SyncAgentModelOption::default()
        }],
        fetched_at_ms: 1,
    }
}

fn action(panel_id: &str, model_id: &str, effort: &str) -> SyncSetAgentModelAction {
    SyncSetAgentModelAction {
        panel_id: panel_id.into(),
        model_id: model_id.into(),
        effort: effort.into(),
    }
}

#[cfg(unix)]
fn fake_codex(dir: &std::path::Path) -> String {
    use std::os::unix::fs::PermissionsExt as _;
    let path = dir.join("fake-codex.sh");
    std::fs::write(
        &path,
        "#!/bin/sh\necho ready\nwhile IFS= read -r line; do\n  case \"$line\" in\n    *'/model gpt-test --reasoning=high'*) echo 'Model changed to gpt-test high for this session only' ;;\n    *) echo \"ignored: $line\" ;;\n  esac\ndone\n",
    )
    .expect("write fake codex");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    path.to_string_lossy().into_owned()
}

#[cfg(unix)]
#[test]
fn home_model_switch_types_the_session_command_and_completes_on_the_agent_confirmation() {
    let (tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Agents");
    let pid = app
        .board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Codex,
                command: Some(fake_codex(tmp.path())),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("panel");
    let local = app.board.panel(pid).expect("panel").local_id.clone();
    let ready_by = Instant::now() + Duration::from_secs(10);
    while Instant::now() < ready_by {
        let text = app.board.panel(pid).and_then(|p| p.terminal()?.try_last_lines_text(10));
        if text.is_some_and(|t| t.contains("ready")) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    app.sync.test_agent_catalogs = vec![codex_catalog()];

    assert!(
        app.start_model_switch("away-1", 7, &action(&local, "gpt-test", "high"))
            .is_none()
    );
    let busy = app.start_model_switch("away-1", 8, &action(&local, "gpt-test", "low"));
    assert_eq!(busy.map(|(o, _)| o), Some(SyncInputOutcome::Refused));

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut finished = Vec::new();
    while finished.is_empty() && Instant::now() < deadline {
        finished = app.step_model_switches(Instant::now());
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(finished.len(), 1, "the job must finish");
    let (device, seq, outcome, detail) = &finished[0];
    assert_eq!((device.as_str(), *seq), ("away-1", 7));
    assert_eq!(*outcome, SyncInputOutcome::Delivered, "{detail}");
    assert_eq!(app.sync.model_switches.len(), 0);
    app.board.shutdown_terminal_panels();
}

#[cfg(unix)]
#[test]
fn home_model_switch_refuses_values_outside_the_catalog_and_missing_panels() {
    let (tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Agents");
    let pid = app
        .board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Codex,
                command: Some(fake_codex(tmp.path())),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("panel");
    let local = app.board.panel(pid).expect("panel").local_id.clone();

    let no_catalog = app.start_model_switch("away-1", 1, &action(&local, "gpt-test", "high"));
    assert_eq!(no_catalog.map(|(o, _)| o), Some(SyncInputOutcome::Refused));

    app.sync.test_agent_catalogs = vec![codex_catalog()];
    let unknown_model = app.start_model_switch("away-1", 2, &action(&local, "gpt-other", "high"));
    assert_eq!(unknown_model.map(|(o, _)| o), Some(SyncInputOutcome::Refused));
    let unknown_effort = app.start_model_switch("away-1", 3, &action(&local, "gpt-test", "max"));
    assert_eq!(unknown_effort.map(|(o, _)| o), Some(SyncInputOutcome::Refused));
    let missing = app.start_model_switch("away-1", 4, &action("no-such-panel", "gpt-test", "high"));
    assert_eq!(missing.map(|(o, _)| o), Some(SyncInputOutcome::TargetMissing));
    assert_eq!(app.sync.model_switches.len(), 0);
    app.board.shutdown_terminal_panels();
}

#[test]
fn home_model_switch_puts_the_settings_back_when_the_agent_does_not_confirm() {
    let (tmp, mut app) = test_app();
    let path = tmp.path().join("settings.json");
    let original = "{\n  \"model\": \"opus\",\n  \"theme\": \"dark\"\n}\n";
    std::fs::write(&path, original).expect("write settings");
    let saved = AgentSettingsFile::new(path.clone(), &["model"])
        .capture()
        .expect("capture");
    std::fs::write(&path, "{\"model\": \"sonnet\", \"theme\": \"dark\"}").expect("agent saves the change");
    let step = Confirmation {
        marker: "Set model to",
        value: "sonnet".into(),
        timeout: Duration::from_secs(8),
    };
    let missing_panel = horizon_core::PanelId(u64::MAX);
    app.sync.model_switches = vec![ModelSwitchJob::confirming_for_test(
        missing_panel,
        saved,
        step,
        Instant::now(),
    )];

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut finished = Vec::new();
    while finished.is_empty() && Instant::now() < deadline {
        finished = app.step_model_switches(Instant::now());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(finished.len(), 1, "the job must finish");
    assert_eq!(finished[0].2, SyncInputOutcome::TargetMissing, "{}", finished[0].3);
    assert_eq!(std::fs::read_to_string(&path).expect("read settings"), original);
}

#[cfg(unix)]
#[test]
fn home_model_switch_refuses_an_overlapping_change_for_another_panel_with_the_same_settings_file() {
    let (tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Agents");
    let script = tmp.path().join("quiet-agent.sh");
    std::fs::write(&script, "#!/bin/sh\nexec sleep 30\n").expect("write script");
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let mut locals = Vec::new();
    for _ in 0..2 {
        let pid = app
            .board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Agy,
                    command: Some(script.to_string_lossy().into_owned()),
                    ..PanelOptions::default()
                },
                ws,
            )
            .expect("panel");
        locals.push(app.board.panel(pid).expect("panel").local_id.clone());
    }
    app.sync.test_agent_catalogs = vec![SyncAgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Agy as i32,
        models: vec![SyncAgentModelOption {
            id: "gemini-test".into(),
            label: "Gemini Test".into(),
            efforts: vec!["low".into(), "high".into()],
            ..SyncAgentModelOption::default()
        }],
        fetched_at_ms: 1,
    }];

    // Only the start runs: the settings file is read on a worker thread and nothing is written.
    assert!(
        app.start_model_switch("away-1", 1, &action(&locals[0], "gemini-test", "high"))
            .is_none()
    );
    let overlap = app.start_model_switch("away-1", 2, &action(&locals[1], "gemini-test", "low"));
    assert_eq!(overlap.map(|(o, _)| o), Some(SyncInputOutcome::Refused));
    app.sync.model_switches.clear();
    app.board.shutdown_terminal_panels();
}
