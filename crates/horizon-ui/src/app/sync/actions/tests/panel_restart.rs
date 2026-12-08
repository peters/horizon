use std::path::Path;
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::sync::{
    SyncBoardAction, SyncBoardActionKind, SyncDeviceRole, SyncInputOutcome, SyncRestartPanelAction,
};
use horizon_core::{PanelId, PanelKind, PanelOptions};

use super::{mk_sub, setup_away_fit_mirror, test_app};
use crate::app::HorizonApp;

fn restart_action(panel_id: &str) -> SyncBoardAction {
    SyncBoardAction {
        action: Some(SyncBoardActionKind::RestartPanel(SyncRestartPanelAction {
            panel_id: panel_id.into(),
        })),
    }
}

fn launch_count(log: &Path) -> usize {
    std::fs::read_to_string(log).map_or(0, |text| text.lines().count())
}

fn wait_for_launches(log: &Path, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while launch_count(log) < count {
        assert!(Instant::now() < deadline, "the program did not start {count} times");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A panel of `kind` whose program is a script that adds one line to `log` at
/// each start. An agent kind adds its own arguments, which the script ignores.
fn logging_panel(app: &mut HorizonApp, kind: PanelKind, log: &Path, cwd: &Path) -> PanelId {
    use std::os::unix::fs::PermissionsExt as _;

    let script = log.with_extension("sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\necho $$ >> '{}'\nexec sleep 60\n", log.display()),
    )
    .expect("script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).expect("mode");
    let workspace = app.board.ensure_workspace();
    app.create_panel_with_options(
        PanelOptions {
            name: Some("Program".into()),
            kind,
            command: Some(script.display().to_string()),
            cwd: Some(cwd.to_path_buf()),
            ..PanelOptions::default()
        },
        workspace,
    )
    .expect("panel")
}

#[test]
fn home_restarts_an_agent_panel_for_an_away_device_and_refuses_other_targets() {
    let ctx = Context::default();
    let (temp, mut app) = test_app();
    let agent_log = temp.path().join("agent-launches.log");
    let command_log = temp.path().join("command-launches.log");
    let agent = logging_panel(&mut app, PanelKind::OpenCode, &agent_log, temp.path());
    let command = logging_panel(&mut app, PanelKind::Command, &command_log, temp.path());
    app.settle_panel_starts();
    wait_for_launches(&agent_log, 1);
    wait_for_launches(&command_log, 1);
    let agent_local = app.board.panel(agent).expect("agent").local_id.clone();
    let command_local = app.board.panel(command).expect("command").local_id.clone();

    let (outcome, _) = app.execute_inbound_board_action(&ctx, "away-1", restart_action("p-missing"));
    assert_eq!(outcome, SyncInputOutcome::TargetMissing);

    let (outcome, detail) = app.execute_inbound_board_action(&ctx, "away-1", restart_action(&command_local));
    assert_eq!(outcome, SyncInputOutcome::Refused);
    assert_eq!(detail, "the panel has no program to restart");
    assert!(app.panels_to_restart.is_empty(), "a refused restart queues nothing");

    let (outcome, detail) = app.execute_inbound_board_action(&ctx, "away-1", restart_action(&agent_local));
    assert_eq!(outcome, SyncInputOutcome::Delivered, "{detail}");
    assert_eq!(
        app.panels_to_restart,
        vec![agent],
        "the home queues its own restart of the panel"
    );

    // The queued restart is the restart of the home: it starts the program again in the same panel.
    app.panels_to_restart.clear();
    app.finish_panel_restart(agent);
    app.settle_panel_restarts();
    wait_for_launches(&agent_log, 2);
    assert_eq!(app.board.panel(agent).expect("agent").local_id, agent_local);
    assert_eq!(launch_count(&command_log), 1, "no other panel starts again");
    app.board.shutdown_terminal_panels();
}

#[test]
fn home_finds_no_restart_target_in_a_panel_that_it_mirrors_from_another_home() {
    let (ctx, _tmp, mut app, mirror) = setup_away_fit_mirror("home-restart-mirror.db");
    let mirror_local = app.board.panel(mirror).expect("mirror").local_id.clone();

    let (outcome, _) = app.execute_inbound_board_action(&ctx, "away-1", restart_action(&mirror_local));

    assert_eq!(outcome, SyncInputOutcome::TargetMissing);
    assert!(app.panels_to_restart.is_empty());
    assert!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().is_empty());
}

fn assert_mirror_untouched(app: &HorizonApp, mirror: PanelId) {
    assert!(app.sync.is_mirror_panel(mirror), "the panel stays a mirror");
    assert!(
        !app.board.panel(mirror).expect("mirror").is_starting(),
        "no program starts on this device"
    );
    assert!(app.panels_to_restart.is_empty());
    assert_eq!(app.panel_restarts.in_flight_count(), 0);
    assert!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().is_empty());
}

#[test]
fn away_restart_of_a_mirror_without_its_home_starts_nothing_here_and_says_why() {
    // The stub subscriber never connects, so the home cannot get a restart now.
    let (_ctx, _tmp, mut app, mirror) = setup_away_fit_mirror("away-restart-offline.db");

    app.queue_panel_restart(mirror);

    assert_mirror_untouched(&app, mirror);
    let notice = app.sync.notice.as_ref().expect("notice").0.as_str();
    assert!(notice.starts_with("The home is not connected."), "{notice}");
}

#[test]
fn away_restart_of_a_mirror_on_a_view_only_device_starts_nothing_here_and_says_why() {
    let (_ctx, tmp, mut app, mirror) = setup_away_fit_mirror("away-restart-view.db");
    app.template_config.sync.set_device_role(SyncDeviceRole::ViewAndApprove);
    app.sync.pub_sub.1 = Some(mk_sub(
        &tmp,
        "away-restart-view-only.db",
        SyncDeviceRole::ViewAndApprove,
    ));

    app.queue_panel_restart(mirror);

    assert_mirror_untouched(&app, mirror);
    let notice = app.sync.notice.as_ref().expect("notice").0.as_str();
    assert!(notice.starts_with("This device can only view."), "{notice}");
}

#[test]
fn away_restart_goes_only_to_a_reachable_home_through_a_hub_that_knows_the_action() {
    use super::super::board::mirror_restart_refusal;

    assert_eq!(mirror_restart_refusal(true, true, true), None);
    let older_hub = mirror_restart_refusal(true, true, false).expect("refusal");
    assert!(
        older_hub.starts_with("The hub of this home cannot restart a panel."),
        "{older_hub}"
    );
    // The role and the connection come first: an offline hub names no capability.
    assert!(
        mirror_restart_refusal(true, false, false)
            .expect("refusal")
            .starts_with("The home is not connected.")
    );
    assert!(
        mirror_restart_refusal(false, true, true)
            .expect("refusal")
            .starts_with("This device can only view.")
    );
}
