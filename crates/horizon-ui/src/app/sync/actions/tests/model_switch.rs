use std::time::{Duration, Instant};

use horizon_core::sync::{
    AgentSettingsFile, Confirmation, SwitchStep, SyncAgentModelCatalog, SyncAgentModelOption, SyncInputOutcome,
    SyncPanelKind, SyncSetAgentModelAction, plan_model_switch,
};
use horizon_core::{PanelKind, PanelOptions};

use super::super::model_switch::ModelSwitchJob;
use crate::app::test_support::test_app;

pub(super) fn codex_catalog() -> SyncAgentModelCatalog {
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

pub(super) fn action(panel_id: &str, model_id: &str, effort: &str) -> SyncSetAgentModelAction {
    SyncSetAgentModelAction {
        panel_id: panel_id.into(),
        model_id: model_id.into(),
        effort: effort.into(),
        ..Default::default()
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
        other_levels: Vec::new(),
        timeout: Duration::from_secs(8),
        question: None,
        rejection: None,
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

/// The `Confirm` step that the home plans for `/model sonnet` in Claude Code.
pub(super) fn claude_sonnet_confirmation() -> Confirmation {
    let catalog = SyncAgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Claude as i32,
        models: vec![SyncAgentModelOption {
            id: "sonnet".into(),
            label: "Sonnet".into(),
            ..SyncAgentModelOption::default()
        }],
        fetched_at_ms: 1,
    };
    plan_model_switch(SyncPanelKind::Claude, Some(&catalog), "sonnet", "")
        .expect("plan")
        .steps
        .into_iter()
        .find_map(|step| match step {
            SwitchStep::Confirm(confirmation) => Some(confirmation),
            _ => None,
        })
        .expect("a confirmation")
}

#[cfg(unix)]
struct StandInOutcome {
    outcome: SyncInputOutcome,
    detail: String,
    settings: String,
    original: String,
}

/// Run a Claude Code stand-in that prints `script_body`, with a job that already sent `/model sonnet` and waits for
/// its answer. Drives `step_model_switches` at a fixed test clock `t0` (0 ms into the 8 s confirmation deadline), so
/// finishing proves the confirmation or rejection was handled strictly before the timeout without depending on host
/// shell-spawn latency under CPU load.
#[cfg(unix)]
fn run_claude_stand_in(script_body: &str) -> StandInOutcome {
    let (tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Agents");
    let script = tmp.path().join("claude-stand-in.sh");
    std::fs::write(&script, format!("#!/bin/sh\n{script_body}")).expect("write script");
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let panel_id = app
        .board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Claude,
                command: Some(script.to_string_lossy().into_owned()),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("panel");
    let path = tmp.path().join("settings.json");
    let original = "{\n  \"model\": \"fable\"\n}\n".to_string();
    std::fs::write(&path, &original).expect("write settings");
    let saved = AgentSettingsFile::new(path.clone(), &["model"])
        .capture()
        .expect("capture");
    let t0 = Instant::now();
    app.sync.model_switches = vec![ModelSwitchJob::confirming_for_test(
        panel_id,
        saved,
        claude_sonnet_confirmation(),
        t0 + Duration::from_secs(8),
    )];

    let wall_deadline = Instant::now() + Duration::from_secs(15);
    let mut finished = Vec::new();
    while finished.is_empty() && Instant::now() < wall_deadline {
        finished = app.step_model_switches(t0);
        std::thread::sleep(Duration::from_millis(20));
    }
    let settings = std::fs::read_to_string(&path).expect("read settings");
    app.board
        .shutdown_terminal_panels_with_homes(Some(tmp.path()), Some(tmp.path()));
    assert_eq!(
        finished.len(),
        1,
        "the job must finish before the 8 s confirmation timeout"
    );
    let (_, _, outcome, detail) = finished.remove(0);
    StandInOutcome {
        outcome,
        detail,
        settings,
        original,
    }
}

#[cfg(unix)]
#[test]
fn home_model_switch_accepts_the_claude_switch_question_for_the_requested_model() {
    let run = run_claude_stand_in(
        "printf '  Switch model?\\n  Your next response will be slower and use more tokens\\n'\n\
         printf '  \\342\\235\\257 1. Yes, switch to Sonnet 5.5\\n    2. No, go back\\n'\n\
         printf '  Enter to confirm \\302\\267 Esc to cancel\\n'\n\
         IFS= read -r answer\n\
         if [ -z \"$answer\" ]; then echo '  Set model to Sonnet 5.5 and saved as your default'; \\\n\
         else echo \"  unexpected: $answer\"; fi\n\
         exec sleep 30\n",
    );
    assert_eq!(run.outcome, SyncInputOutcome::Delivered, "{}", run.detail);
    assert_eq!(run.settings, run.original, "the saved default goes back");
}

#[cfg(unix)]
#[test]
fn home_model_switch_reports_a_kept_model_at_once() {
    let run = run_claude_stand_in("echo '  Kept model as Fable 5.2'\nexec sleep 30\n");
    assert_eq!(run.outcome, SyncInputOutcome::Refused);
    assert_eq!(run.detail, "Claude Code kept the current model");
    assert_eq!(run.settings, run.original);
}
