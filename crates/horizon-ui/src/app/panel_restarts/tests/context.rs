//! Exercise the real restart queue and PTY with an isolated home and no agent credentials.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

use horizon_core::{AgentSessionBinding, HorizonHome, PanelId, PanelKind, PanelOptions, PanelResume};

use super::wait_for_line_count;
use crate::app::HorizonApp;
use crate::app::test_support::{end_board_programs, test_app};

const CHILD: &str = "HORIZON_TEST_RESTART_CONTEXT_CHILD";
const TEST: &str = "app::panel_restarts::tests::context::manual_restart_marks_only_the_conversation_it_resumes";
const FIRST: &str = "00000000-0000-0000-0000-000000000101";
const SECOND: &str = "00000000-0000-0000-0000-000000000102";

#[test]
fn manual_restart_marks_only_the_conversation_it_resumes() {
    if std::env::var_os(CHILD).is_some() {
        exercise_restarts();
        return;
    }
    let dir = tempfile::tempdir().expect("private home");
    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", TEST, "--nocapture"])
        .env_clear()
        .env(CHILD, "1")
        .env("HOME", dir.path())
        .env("HORIZON_HOME", dir.path().join(".horizon"))
        .env("TMPDIR", std::env::temp_dir())
        .env("PATH", "/usr/bin:/bin")
        .env("SHELL", "/bin/bash")
        .env("HORIZON_WORK_RESTORED_SESSION", "inherited")
        .current_dir(dir.path())
        .output()
        .expect("child test");
    assert!(
        output.status.success() && dir.path().join("passed").exists(),
        "child test failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn exercise_restarts() {
    let (temp, mut app) = test_app();
    let hooks = HorizonHome::resolve()
        .agent_work_plugin_dir_for_host(horizon_core::browser::manifest::host_instance())
        .join("hooks");
    fs::create_dir_all(&hooks).expect("work plugin");
    let plugin = hooks.join("hooks.json");
    fs::write(&plugin, "{}").expect("plugin marker");
    let script = temp.path().join("standin");
    fs::write(
        &script,
        "#!/bin/sh\nprintf '%s|%s|%s\\n' \"$HORIZON_WORK_KIND\" \"$HORIZON_WORK_RESTORED_SESSION\" \"$*\" >> launches\nexec cat\n",
    )
    .expect("stand-in");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("executable");
    let log = temp.path().join("launches");
    let workspace = app.board.ensure_workspace();
    let options = |kind| PanelOptions {
        kind,
        command: Some(script.display().to_string()),
        cwd: Some(temp.path().to_path_buf()),
        resume: PanelResume::Session {
            session_id: FIRST.into(),
        },
        ..PanelOptions::default()
    };

    let id = app
        .create_panel_with_options(options(PanelKind::Codex), workspace)
        .expect("panel");
    app.settle_panel_starts();
    assert!(
        launch(&log, 1).starts_with("codex||"),
        "an initial launch has no notice"
    );
    app.queue_panel_restart(id);
    app.queue_panel_restart(id);
    settle(&mut app, id);
    let resumed = launch(&log, 2);
    assert_eq!(resumed, format!("codex|{FIRST}|resume {FIRST}"), "no prompt argument");

    app.queue_panel_restart_without_notice(id);
    app.queue_panel_restart(id);
    settle(&mut app, id);
    assert!(
        launch(&log, 3).starts_with("codex||"),
        "a duplicate must not promote an update"
    );

    app.queue_panel_restart(id);
    assert!(app.rebind_and_restart_panel_session(
        id,
        AgentSessionBinding::new(PanelKind::Codex, SECOND.into(), None, None, None),
    ));
    settle(&mut app, id);
    assert_eq!(
        launch(&log, 4),
        format!("codex||resume {SECOND}"),
        "no notice on rebind"
    );

    let id = app
        .create_panel_with_options(options(PanelKind::Claude), workspace)
        .expect("panel");
    app.settle_panel_starts();
    assert!(launch(&log, 5).starts_with("claude||"));
    app.queue_panel_restart(id);
    settle(&mut app, id);
    let fresh = launch(&log, 6);
    assert!(
        fresh.starts_with("claude||") && fresh.contains(&format!("--session-id {FIRST}")),
        "{fresh}"
    );

    let project = Path::new(".claude/projects/example");
    fs::create_dir_all(project).expect("project");
    fs::write(project.join(format!("{FIRST}.jsonl")), "{}\n").expect("transcript");
    app.queue_panel_restart(id);
    settle(&mut app, id);
    let resumed = launch(&log, 7);
    assert!(
        resumed.starts_with(&format!("claude|{FIRST}|")) && resumed.contains(&format!("--resume {FIRST}")),
        "{resumed}"
    );

    fs::remove_file(plugin).expect("disable hooks");
    app.queue_panel_restart(id);
    settle(&mut app, id);
    assert!(launch(&log, 8).starts_with("||"), "no owner, no notice");
    end_board_programs(&mut app);
    fs::write("passed", "").expect("child ran");
}

fn launch(path: &Path, count: usize) -> String {
    let mut lines = wait_for_line_count(path, count, Duration::from_secs(5));
    assert_eq!(lines.len(), count);
    lines.pop().expect("launch")
}

fn settle(app: &mut HorizonApp, id: PanelId) {
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.apply_panel_transitions(&ctx);
        if !app.attention.has_pending_restart(id) {
            break;
        }
        assert!(Instant::now() < deadline, "session reconciliation did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
    app.settle_panel_restarts();
    assert!(!app.panel_restarts.pending_notices.contains(&id));
}

#[test]
fn cancelled_restart_notices_do_not_reach_a_later_launch() {
    let mut restarts = super::super::PanelRestarts::default();
    restarts.request_notice(PanelId(1));
    restarts.request_notice(PanelId(2));
    restarts.cancel(PanelId(1));
    assert!(!restarts.pending_notices.contains(&PanelId(1)));
    assert!(restarts.pending_notices.contains(&PanelId(2)));
    restarts.clear();
    assert!(!restarts.pending_notices.contains(&PanelId(2)));
}
