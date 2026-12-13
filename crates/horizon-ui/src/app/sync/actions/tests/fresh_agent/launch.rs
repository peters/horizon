use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::sync::{SyncBoardAction, SyncBoardActionKind, SyncInputOutcome};

use super::{create, test_app};
use crate::app::test_support::end_board_programs;

const CHILD: &str = "HORIZON_TEST_FRESH_SYNC_CHILD";
const TEST: &str = "app::sync::actions::tests::fresh_agent::launch::fresh_panel_starts_on_the_main_screen";
const PROGRAM: &str = r#"#!/bin/sh
if [ "$1" = --help ]; then
    echo "  --approve-for-me"
    exit 0
fi
printf '%s\n' "$@" > "$HOME/launch"
case " $* " in
    *" --no-alt-screen "*) ;;
    *) printf '\033[?1049h' ;;
esac
printf 'AGENT-READY\n'
exec cat
"#;

#[test]
fn fresh_panel_starts_on_the_main_screen() {
    if std::env::var_os(CHILD).is_some() {
        launch_on_home();
        return;
    }
    let dir = tempfile::tempdir().expect("private home");
    let home = dir.path();
    let program = home.join("codex");
    fs::write(&program, PROGRAM).expect("stand-in");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).expect("executable");
    fs::write(home.join(".bashrc"), "").expect("empty shell settings");
    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", TEST, "--nocapture"])
        .env_clear()
        .env(CHILD, "1")
        .env("HOME", home)
        .env("HORIZON_HOME", home.join(".horizon"))
        .env("TMPDIR", std::env::temp_dir())
        .env("SHELL", "/bin/bash")
        .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
        .current_dir(home)
        .output()
        .expect("child test");
    assert!(
        output.status.success(),
        "child test failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let args = fs::read_to_string(home.join("launch")).expect("the stand-in ran");
    assert_eq!(args.lines().filter(|a| *a == "--no-alt-screen").count(), 1);
    assert_eq!(args.lines().filter(|a| *a == "--approve-for-me").count(), 1);
    assert!(!args.lines().any(|a| a == "resume"));
}

fn launch_on_home() {
    assert_eq!(
        fs::read_to_string("codex").expect("isolated working directory"),
        PROGRAM
    );
    let (_temp, mut app) = test_app();
    let workspace = app.board.create_workspace("Work");
    let mut request = create("Codex 1a2b3c4d", "");
    request.workspace_id = app.board.workspace(workspace).expect("workspace").local_id.clone();
    let action = SyncBoardAction {
        action: Some(SyncBoardActionKind::CreatePanel(request)),
    };
    let (outcome, detail) = app.execute_inbound_board_action(&Context::default(), "away-1", action);
    assert_eq!(outcome, SyncInputOutcome::Delivered, "{detail}");
    app.settle_panel_starts();

    let panel = app.board.panels.first_mut().expect("new panel");
    let deadline = Instant::now() + Duration::from_secs(10);
    let alternate = loop {
        panel.process_output();
        let terminal = panel.terminal().expect("terminal");
        if terminal.viewport_text().iter().any(|row| row.contains("AGENT-READY")) {
            break terminal.is_alternate_screen();
        }
        assert!(Instant::now() < deadline, "the stand-in did not start");
        std::thread::sleep(Duration::from_millis(10));
    };
    end_board_programs(&mut app);
    assert!(!alternate, "an alternate screen forces a fallback to Terminal");
}
