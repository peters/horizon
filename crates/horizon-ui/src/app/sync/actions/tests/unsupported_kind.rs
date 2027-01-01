//! A device of an older version can still ask for an agent that this home no longer supports.

use super::*;

const REMOVED_KIND_NUMBERS: [i32; 2] = [5, 7];

#[test]
fn home_refuses_a_new_panel_of_a_kind_that_it_does_not_support() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Home");
    let ws_local = app.board.workspace(ws).expect("workspace").local_id.clone();

    // The decoder of the home replaces a number that it does not know with `Unspecified`.
    for kind in REMOVED_KIND_NUMBERS
        .into_iter()
        .chain([SyncPanelKind::Unspecified as i32])
    {
        let action = SyncBoardActionKind::CreatePanel(SyncCreatePanelAction {
            workspace_id: ws_local.clone(),
            kind,
            name: "Agent".into(),
            command: "agent --from-an-older-device".into(),
            ..Default::default()
        });
        let (outcome, detail) =
            app.execute_inbound_board_action(&ctx, "away-1", SyncBoardAction { action: Some(action) });

        assert_eq!(outcome, SyncInputOutcome::Refused, "kind {kind}");
        assert_eq!(detail, "This home does not support this kind of panel.");
        assert!(app.board.panels.is_empty(), "kind {kind} starts nothing");
    }
}

#[test]
fn home_refuses_a_machine_panel_with_a_program_that_it_does_not_support() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let _ = app.board.create_workspace("Cloud");
    app.remote_hosts_catalog = RemoteHostCatalog {
        hosts: vec![sample_registered_host("gpu-box")],
        refreshed_at: None,
    };

    for preset in ["open_code", "opencode", "kilo_code", "kilocode", "no-such-agent"] {
        let action = SyncBoardActionKind::OpenMachinePanel(SyncOpenMachinePanelAction {
            machine_name: "gpu-box".into(),
            preset: preset.into(),
            ..Default::default()
        });
        let (outcome, detail) =
            app.execute_inbound_board_action(&ctx, "away-1", SyncBoardAction { action: Some(action) });

        assert_eq!(outcome, SyncInputOutcome::Refused, "{preset}");
        assert_eq!(detail, "This home does not support this kind of panel.");
        assert!(app.board.panels.is_empty(), "{preset} starts nothing");
    }
}
