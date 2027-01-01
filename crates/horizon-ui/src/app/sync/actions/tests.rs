use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::machine_watch::{
    MachineWatchLink, MachineWatchSnapshot, MachineWatchState, WatchedAgent, WatchedAgentState, WatchedSession,
};
use horizon_core::sync::{
    SyncArrangeWorkspaceAction, SyncAttention, SyncBoardAction, SyncBoardActionKind, SyncBoardSummary,
    SyncClosePanelAction, SyncCloseWorkspaceAction, SyncCreatePanelAction, SyncCreateWorkspaceAction, SyncDeviceRole,
    SyncFitPanelAction, SyncInputOutcome, SyncMovePanelAction, SyncMoveWorkspaceAction, SyncNodeSummary,
    SyncOpenMachinePanelAction, SyncPanelKind, SyncPanelSummary, SyncRenamePanelAction, SyncRenameWorkspaceAction,
    SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceLayoutPreset, SyncWorkspaceSummary,
};
use horizon_core::{
    MachineFacts, PanelKind, PanelOptions, PresetConfig, RemoteHost, RemoteHostCatalog, RemoteHostSources,
    RemoteHostStatus, SshConnection, WorkspaceLayout,
};

use super::fit_lease::{FIT_LEASE_RENEW_INTERVAL, FIT_LEASE_TTL};
use crate::app::test_support::test_app;

mod browser_engine;
mod fit_insets;
mod fresh_agent;
mod machine_activity;
mod message_queue;
mod mirror_engine;
mod model_switch;
mod model_switch_answers;
mod model_switch_guards;
mod model_switch_live_line;
mod model_switch_settings;
mod model_switch_waiting;
mod panel_restart;
mod panel_width;
mod repo_clone_workspace;
mod unsupported_kind;

fn sample_registered_host(name: &str) -> RemoteHost {
    RemoteHost {
        label: name.to_owned(),
        ssh_connection: SshConnection {
            host: "10.99.0.42".to_owned(),
            port: Some(2222),
            user: Some("secret-user".to_owned()),
            identity_file: Some("/home/user/.ssh/id_secret".to_owned()),
            proxy_jump: Some("bastion.internal".to_owned()),
            extra_args: vec!["-o".into(), "BatchMode=yes".into()],
            ..SshConnection::default()
        },
        sources: RemoteHostSources {
            machines_file: true,
            ..RemoteHostSources::default()
        },
        status: RemoteHostStatus::Unknown,
        last_seen_secs: None,
        os: None,
        hostname: None,
        tags: Vec::new(),
        ips: Vec::new(),
        default_folder: Some("/workspace/repo".to_owned()),
        machine_facts: Some(MachineFacts {
            provider: Some("RunPod".to_owned()),
            size: Some("NVIDIA A40".to_owned()),
            place: Some("EU-SE-1".to_owned()),
            price_per_hour: Some("$0.59/h".to_owned()),
            ..MachineFacts::default()
        }),
    }
}

#[test]
fn home_collect_sync_machines_excludes_ssh_secrets_and_includes_watched_sessions() {
    let (_tmp, mut app) = test_app();
    app.remote_hosts_catalog = RemoteHostCatalog {
        hosts: vec![sample_registered_host("gpu-box")],
        refreshed_at: None,
    };
    app.machine_watch.snapshot = Arc::new(MachineWatchSnapshot {
        version: 1,
        machines: vec![MachineWatchState {
            machine: "gpu-box".to_owned(),
            link: MachineWatchLink::Connected,
            sessions: vec![WatchedSession {
                name: "train_1".to_owned(),
                agent: Some(WatchedAgent {
                    kind: PanelKind::Codex,
                    state: WatchedAgentState::NeedsYou,
                    label: "ml".to_owned(),
                }),
                folder: Some("ml".to_owned()),
                command: Some("codex".to_owned()),
            }],
        }],
        needs_you: 1,
        done: 0,
    });

    let machines = app.collect_sync_machines();
    assert_eq!(machines.len(), 1);
    let m = &machines[0];
    assert_eq!([&m.name, &m.provider, &m.size], ["gpu-box", "RunPod", "NVIDIA A40"]);
    assert_eq!(
        [&m.place, &m.price_per_hour, &m.folder, &m.status],
        ["EU-SE-1", "$0.59/h", "/workspace/repo", "connected"]
    );
    assert_eq!(m.sessions.len(), 1);
    assert_eq!(m.sessions[0].session, "train_1");
    assert_eq!(m.sessions[0].attention, SyncAttention::NeedsYou as i32);
    assert_eq!(m.sessions[0].agent_kind, SyncPanelKind::Codex as i32);

    // Security invariant: SSH target/credentials must never appear in published metadata.
    let debug_repr = format!("{m:?}");
    for secret in ["10.99.0.42", "2222", "secret-user", "id_secret", "bastion.internal"] {
        assert!(!debug_repr.contains(secret), "secret leaked: {secret}");
    }
}

#[test]
fn home_executes_open_machine_panel_for_registered_machine_and_rejects_unknown() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Cloud");
    let ws_local = app.board.workspace(ws).expect("ws").local_id.clone();
    let mut host = sample_registered_host("gpu-box");
    (host.ssh_connection.host, host.ssh_connection.port) = ("127.0.0.1".into(), Some(1));
    app.remote_hosts_catalog = RemoteHostCatalog {
        hosts: vec![host],
        refreshed_at: None,
    };
    let open_act = |name: &str, sess: &str| SyncBoardAction {
        action: Some(SyncBoardActionKind::OpenMachinePanel(SyncOpenMachinePanelAction {
            machine_name: name.into(),
            session: sess.into(),
            preset: "shell".into(),
            folder: String::new(),
            workspace_id: ws_local.clone(),
        })),
    };

    let (missing, _) = app.execute_inbound_board_action(&ctx, "away-1", open_act("unknown-box", ""));
    assert_eq!(missing, SyncInputOutcome::TargetMissing);

    let (opened, detail) = app.execute_inbound_board_action(&ctx, "away-1", open_act("gpu-box", "work_1"));
    assert_eq!(opened, SyncInputOutcome::Delivered, "{detail}");
    let p = &app.board.panels[0];
    assert_eq!(app.board.panels.len(), 1);
    assert_eq!(
        (p.kind, p.machine(), p.machine_session()),
        (PanelKind::Ssh, Some("gpu-box"), Some("work_1"))
    );
    app.board.shutdown_terminal_panels();
}

fn fit_act(panel_id: &str, rows: u32, cols: u32, release: bool) -> SyncFitPanelAction {
    SyncFitPanelAction {
        panel_id: panel_id.into(),
        rows,
        cols,
        release,
    }
}

fn term_size(app: &crate::app::HorizonApp, pid: horizon_core::PanelId) -> Option<(u16, u16)> {
    app.board
        .panel(pid)
        .and_then(|p| p.terminal())
        .map(|t| (t.rows(), t.cols()))
}

fn mk_sub(tmp: &tempfile::TempDir, db: &str, role: SyncDeviceRole) -> SyncSubscriber {
    let auth = SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef");
    let u = "ws://127.0.0.1:9/sync";
    let cfg = SyncSubscriberConfig::new(u, auth, tmp.path().join(db), "away-1", "Away", role);
    SyncSubscriber::start(cfg).expect("sub")
}

type AwayFit = (
    Context,
    tempfile::TempDir,
    crate::app::HorizonApp,
    horizon_core::PanelId,
);

fn setup_away_fit_mirror(db_name: &str) -> AwayFit {
    let ctx = Context::default();
    ctx.begin_pass(egui::RawInput::default());
    let mut init_out = ctx.end_pass();
    init_out.textures_delta.clear();
    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(mk_sub(&tmp, db_name, SyncDeviceRole::Full));
    let mut node = SyncNodeSummary::default();
    (node.node_id, node.display_name, node.online) = ("home-node".into(), "Home".into(), true);
    let mut rws = SyncWorkspaceSummary::default();
    (rws.node_id, rws.workspace_id, rws.name) = ("home-node".into(), "ws-home".into(), "Work".into());
    let mut rpn = SyncPanelSummary::default();
    (rpn.node_id, rpn.workspace_id, rpn.panel_id, rpn.name) =
        ("home-node".into(), "ws-home".into(), "p-home".into(), "Shell".into());
    rpn.kind = SyncPanelKind::Shell as i32;
    let sum = SyncBoardSummary {
        store_id: "store-1".into(),
        board_rev: 1,
        nodes: vec![node],
        workspaces: vec![rws],
        panels: vec![rpn],
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    let mirror_pid = app.board.panels[0].id;
    (ctx, tmp, app, mirror_pid)
}

#[test]
fn home_fit_panel_lease_resizes_restores_on_release_and_expires_after_ttl() {
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Work");
    let pid = app
        .board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Shell,
                rows: 24,
                cols: 80,
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("shell");
    let local_id = app.board.panel(pid).expect("panel").local_id.clone();

    let t0 = Instant::now();
    let (oc, _) = app.exec_fit_panel("away-1", &fit_act(&local_id, 42, 132, false), t0);
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert!(app.sync.has_active_home_fit_lease(pid));
    assert_eq!(term_size(&app, pid), Some((42, 132)));

    // Second fit update from holder preserves original (24, 80); another device is rejected.
    let (oc, _) = app.exec_fit_panel(
        "away-1",
        &fit_act(&local_id, 36, 100, false),
        t0 + Duration::from_secs(5),
    );
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert_eq!(term_size(&app, pid), Some((36, 100)));

    let (oc_other, detail) = app.exec_fit_panel(
        "away-2",
        &fit_act(&local_id, 20, 60, false),
        t0 + Duration::from_secs(6),
    );
    assert_eq!(oc_other, SyncInputOutcome::TargetMissing);
    assert!(detail.contains("another device"));
    assert_eq!(term_size(&app, pid), Some((36, 100)));

    // Local resize-commit while a home fit lease is active must not override the leased grid.
    assert!(!app.commit_local_terminal_resize(pid, 24, 80, 8, 17));
    assert_eq!(term_size(&app, pid), Some((36, 100)));

    // Holder release restores original (24, 80); non-holder release is ignored.
    let _ = app.exec_fit_panel("away-2", &fit_act(&local_id, 0, 0, true), t0 + Duration::from_secs(9));
    assert!(app.sync.has_active_home_fit_lease(pid));
    let (oc, _) = app.exec_fit_panel("away-1", &fit_act(&local_id, 0, 0, true), t0 + Duration::from_secs(10));
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert!(!app.sync.has_active_home_fit_lease(pid));
    assert_eq!(term_size(&app, pid), Some((24, 80)));

    // After lease TTL expiry, another device can take over while preserving original (24, 80).
    let _ = app.exec_fit_panel("away-1", &fit_act(&local_id, 50, 140, false), t0);
    let t_exp = t0 + FIT_LEASE_TTL + Duration::from_secs(1);
    let (oc_take, _) = app.exec_fit_panel("away-2", &fit_act(&local_id, 30, 90, false), t_exp);
    assert_eq!(oc_take, SyncInputOutcome::Delivered);
    assert_eq!(term_size(&app, pid), Some((30, 90)));
    assert!(app.expire_home_fit_leases(t_exp + FIT_LEASE_TTL + Duration::from_secs(1)));
    assert!(!app.sync.has_active_home_fit_lease(pid));
    assert_eq!(term_size(&app, pid), Some((24, 80)));
    app.board.shutdown_terminal_panels();
}

#[test]
fn away_fit_toggle_sends_fit_updates_and_releases_on_close() {
    let (ctx, _tmp, mut app, mirror_pid) = setup_away_fit_mirror("away.db");

    // SYNC-20: Fit toggle sends FitPanel(release=false), resize updates, renewal re-sends, and closing releases.
    assert!(app.toggle_sync_panel_fit(&ctx, mirror_pid));
    assert!(app.sync.is_away_panel_fitted(mirror_pid));
    assert_eq!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().len(), 1);

    app.update_sync_panel_fit_if_active(mirror_pid, 34, 96);
    assert_eq!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().len(), 2);

    // Periodic renewal after FIT_LEASE_RENEW_INTERVAL re-sends FitPanel(release=false).
    let t_renew = Instant::now() + FIT_LEASE_RENEW_INTERVAL + Duration::from_secs(1);
    assert!(!app.renew_away_fit_leases(t_renew));
    assert!(app.sync.is_away_panel_fitted(mirror_pid));
    assert_eq!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().len(), 3);
    assert!(!app.renew_away_fit_leases(t_renew + Duration::from_secs(5)));
    assert_eq!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().len(), 3);

    app.board.close_panel(mirror_pid);
    assert!(app.sync.reap_closed(&mut app.board));
    assert!(!app.sync.is_away_panel_fitted(mirror_pid));
    assert_eq!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().len(), 4);
}

#[test]
fn away_fit_renewal_clears_lease_on_send_failure_or_missing_subscriber() {
    let (ctx, tmp, mut app, mirror_pid) = setup_away_fit_mirror("away-renew.db");
    let t_due = Instant::now() + FIT_LEASE_RENEW_INTERVAL + Duration::from_secs(1);

    // 1. Send failure during renewal (e.g. subscriber rejects BoardAction) clears Fitted state.
    assert!(app.toggle_sync_panel_fit(&ctx, mirror_pid));
    app.sync.pub_sub.1 = Some(mk_sub(&tmp, "away-view.db", SyncDeviceRole::ViewAndApprove));
    assert!(app.renew_away_fit_leases(t_due));
    assert!(!app.sync.is_away_panel_fitted(mirror_pid));

    // 2. Missing subscriber at renewal time also clears Fitted state.
    app.sync.pub_sub.1 = Some(mk_sub(&tmp, "away-renew2.db", SyncDeviceRole::Full));
    assert!(app.toggle_sync_panel_fit(&ctx, mirror_pid));
    let mut rec = app.sync.pub_sub.1.as_ref().expect("sub").input_records()[0].clone();
    rec.outcome = Some(SyncInputOutcome::TargetMissing);
    rec.detail = "fitted by another device".into();
    assert!(app.reconcile_away_fit_outcomes(&[rec]));
    assert!(!app.sync.is_away_panel_fitted(mirror_pid));

    assert!(app.toggle_sync_panel_fit(&ctx, mirror_pid));
    app.sync.pub_sub.1 = None;
    assert!(app.renew_away_fit_leases(t_due + FIT_LEASE_RENEW_INTERVAL));
    assert!(!app.sync.is_away_panel_fitted(mirror_pid));
}

#[test]
fn home_executes_workspace_board_actions() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let _ws1 = app.board.create_workspace("Home");

    let (oc, _) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::CreateWorkspace(SyncCreateWorkspaceAction {
                name: "API".into(),
                cwd: String::new(),
                color_idx: 2,
            })),
        },
    );
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert_eq!(app.board.workspaces.len(), 2);
    let ws2 = app.board.workspaces[1].id;
    let ws2_local = app.board.workspaces[1].local_id.clone();

    let (oc, _) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::RenameWorkspace(SyncRenameWorkspaceAction {
                workspace_id: ws2_local.clone(),
                name: "Backend".into(),
            })),
        },
    );
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert_eq!(app.board.workspace(ws2).expect("ws2").name, "Backend");

    let (oc, _) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::MoveWorkspace(SyncMoveWorkspaceAction {
                workspace_id: ws2_local.clone(),
                position_x: 420.0,
                position_y: 180.0,
            })),
        },
    );
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert_eq!(app.board.workspace(ws2).expect("ws2").position, [420.0, 180.0]);

    let (oc, _) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::CloseWorkspace(SyncCloseWorkspaceAction {
                workspace_id: ws2_local,
            })),
        },
    );
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert!(app.board.workspace(ws2).is_none());
}

#[test]
fn home_executes_panel_board_actions() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let ws1 = app.board.create_workspace("Home");
    let ws2 = app.board.create_workspace("Backend");
    let ws1_local = app.board.workspace(ws1).expect("ws1").local_id.clone();
    let ws2_local = app.board.workspace(ws2).expect("ws2").local_id.clone();

    let (oc, detail) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::CreatePanel(SyncCreatePanelAction {
                workspace_id: ws1_local,
                kind: SyncPanelKind::Shell as i32,
                name: "RemoteShell".into(),
                cwd: String::new(),
                command: String::new(),
                browser_engine: 0,
            })),
        },
    );
    assert_eq!(oc, SyncInputOutcome::Delivered, "{detail}");
    assert_eq!(app.board.panels.len(), 1);
    let pid = app.board.panels[0].id;
    let panel_local = app.board.panels[0].local_id.clone();
    assert_eq!(app.board.panels[0].title, "RemoteShell");

    let (oc, _) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::RenamePanel(SyncRenamePanelAction {
                panel_id: panel_local.clone(),
                name: "RenamedShell".into(),
            })),
        },
    );
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert_eq!(app.board.panel(pid).expect("panel").title, "RenamedShell");

    let (oc, _) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::MovePanel(SyncMovePanelAction {
                panel_id: panel_local.clone(),
                target_workspace_id: ws2_local,
                position_x: 150.0,
                position_y: 90.0,
                width: 640.0,
                height: 420.0,
            })),
        },
    );
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert_eq!(app.board.panel_workspace_id(pid), Some(ws2));
    assert_eq!(app.board.panel(pid).expect("panel").layout.size, [640.0, 420.0]);

    let (oc, _) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::ClosePanel(SyncClosePanelAction {
                panel_id: panel_local,
            })),
        },
    );
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert!(app.board.panel(pid).is_none());
    app.board.shutdown_terminal_panels();
}

#[test]
fn away_new_terminal_in_mirror_workspace_forwards_create_panel_without_local_spawn() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let u = "ws://127.0.0.1:9/sync";
    let auth = SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef");
    let s_cfg = SyncSubscriberConfig::new(
        u,
        auth,
        tmp.path().join("away-create.db"),
        "away-1",
        "Away",
        SyncDeviceRole::Full,
    );
    app.sync.pub_sub.1 = Some(SyncSubscriber::start(s_cfg).expect("sub"));

    let mut node = SyncNodeSummary::default();
    (node.node_id, node.display_name, node.online) = ("home-node".into(), "Home".into(), true);
    let mut rws = SyncWorkspaceSummary::default();
    (rws.node_id, rws.workspace_id, rws.name) = ("home-node".into(), "ws-home".into(), "Work".into());
    let mut rpn = SyncPanelSummary::default();
    (rpn.node_id, rpn.workspace_id, rpn.panel_id, rpn.name) =
        ("home-node".into(), "ws-home".into(), "p-home".into(), "Shell".into());
    rpn.kind = SyncPanelKind::Shell as i32;
    let sum = SyncBoardSummary {
        store_id: "store-1".into(),
        board_rev: 1,
        nodes: vec![node],
        workspaces: vec![rws],
        panels: vec![rpn],
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    let mirror_ws = app.board.workspaces[0].id;
    app.board.active_workspace = Some(mirror_ws);

    app.add_panel_to_workspace(
        &ctx,
        mirror_ws,
        PresetConfig {
            name: "Shell".into(),
            alias: None,
            kind: PanelKind::Shell,
            command: None,
            args: Vec::new(),
            resume: horizon_core::PanelResume::Fresh,
            ssh_connection: None,
        },
        None,
    );
    assert_eq!(
        app.board.panels.len(),
        1,
        "must not spawn a local panel in a mirror workspace"
    );
    assert!(app.dir_picker.is_none());
    let recs = app.sync.pub_sub.1.as_ref().expect("sub").input_records();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].target_node_id, "home-node");
    assert!(recs[0].target_panel_id.is_empty());
}

#[test]
fn away_create_new_workspace_routes_to_home_in_full_mode_and_switches_local_in_view_only_mode() {
    use super::super::board_mode::BoardViewMode;

    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let u = "ws://127.0.0.1:9/sync";
    let auth = SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef");
    let s_cfg = SyncSubscriberConfig::new(
        u,
        auth,
        tmp.path().join("away-create-ws.db"),
        "away-1",
        "Away",
        SyncDeviceRole::Full,
    );
    app.sync.pub_sub.1 = Some(SyncSubscriber::start(s_cfg).expect("sub"));
    app.template_config.sync.set_device_role(SyncDeviceRole::Full);

    let mut node = SyncNodeSummary::default();
    (node.node_id, node.display_name, node.online) = ("home-node".into(), "Home".into(), true);
    let mut rws = SyncWorkspaceSummary::default();
    (rws.node_id, rws.workspace_id, rws.name) = ("home-node".into(), "ws-home".into(), "Work".into());
    let sum = SyncBoardSummary {
        store_id: "store-1".into(),
        board_rev: 1,
        nodes: vec![node],
        workspaces: vec![rws],
        panels: Vec::new(),
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    app.sync.cached_summary = Some(sum.clone());
    app.sync_board_mode_after_reconcile(&ctx, "away-1", &sum);
    assert_eq!(app.board_view_mode(), &BoardViewMode::RemoteNode("home-node".into()));
    let ws_count_before = app.board.workspaces.len();

    // In Home mode with Full access, `+` first asks for the home folder.
    app.create_new_workspace(&ctx, None);
    assert!(matches!(
        app.dir_picker.as_ref().and_then(crate::dir_picker::DirPicker::purpose),
        Some(crate::dir_picker::DirPickerPurpose::HomeWorkspace { node_id }) if node_id == "home-node"
    ));
    assert!(app.sync.pub_sub.1.as_ref().unwrap().input_records().is_empty());
    app.create_workspace_on_home("home-node", None);
    assert_eq!(app.board_view_mode(), &BoardViewMode::RemoteNode("home-node".into()));
    assert_eq!(
        app.board.workspaces.len(),
        ws_count_before,
        "must not create a local workspace when forwarding to home"
    );
    let recs = app.sync.pub_sub.1.as_ref().expect("sub").input_records();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].target_node_id, "home-node");

    // 2. In Home mode with ViewAndApprove role, `+` creates a local workspace and switches to Local.
    app.template_config.sync.set_device_role(SyncDeviceRole::ViewAndApprove);
    app.create_new_workspace(&ctx, None);
    assert_eq!(app.board_view_mode(), &BoardViewMode::Local);
    assert_eq!(app.board.workspaces.len(), ws_count_before + 1);
    assert_eq!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().len(), 1);

    // 3. In Local mode even with Full role, `+` creates a local workspace and stays in Local.
    app.template_config.sync.set_device_role(SyncDeviceRole::Full);
    app.create_new_workspace(&ctx, None);
    assert_eq!(app.board_view_mode(), &BoardViewMode::Local);
    assert_eq!(app.board.workspaces.len(), ws_count_before + 2);
    assert_eq!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().len(), 1);
}

#[test]
fn away_view_only_role_rejects_remote_crud_without_local_spawn_or_rename() {
    let (_ctx, tmp, mut app, mirror_pid) = setup_away_fit_mirror("away-view-crud.db");
    let mirror_ws = app.board.panel(mirror_pid).expect("mirror").workspace_id;
    let local_ws = app.board.create_workspace("Local");
    app.template_config.sync.set_device_role(SyncDeviceRole::ViewAndApprove);
    app.sync.pub_sub.1 = Some(mk_sub(&tmp, "away-view-only.db", SyncDeviceRole::ViewAndApprove));

    // Remote create_panel is intercepted (no local spawn) and rejected by the ViewAndApprove subscriber.
    assert!(app.try_remote_create_panel(mirror_ws, PanelKind::Shell, "Denied", None));
    assert_eq!(app.board.panels.len(), 1);
    assert!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().is_empty());

    // Rejected rename does not optimistically rename the mirror panel or workspace locally.
    assert!(app.try_remote_rename_panel(mirror_pid, "Nope"));
    assert_eq!(app.board.panel(mirror_pid).expect("mirror").title, "Shell");
    assert!(app.try_remote_rename_workspace(mirror_ws, "NopeWs"));
    assert_eq!(app.board.workspace(mirror_ws).expect("mirror ws").name, "Work");

    // Moving a mirror panel into a local workspace is consumed without reassigning locally.
    assert!(app.try_remote_move_panel(mirror_pid, Some(local_ws), [0.0, 0.0], [0.0, 0.0]));
    assert_eq!(app.board.panel_workspace_id(mirror_pid), Some(mirror_ws));
}

#[test]
fn home_move_workspace_translates_both_workspace_origin_and_its_panels() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace_at("MoveMe", [100.0, 50.0]);
    let ws_local = app.board.workspace(ws).expect("ws").local_id.clone();
    let pid = app
        .board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Device,
                command: Some("127.0.0.1:5900".into()),
                position: Some([120.0, 90.0]),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("panel");

    let (oc, _) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::MoveWorkspace(SyncMoveWorkspaceAction {
                workspace_id: ws_local,
                position_x: 350.0,
                position_y: 170.0,
            })),
        },
    );
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert_eq!(app.board.workspace(ws).expect("ws").position, [350.0, 170.0]);
    assert_eq!(app.board.panel(pid).expect("panel").layout.position, [370.0, 210.0]);
}

#[test]
fn mirror_panel_workspace_create_skips_without_sending_orphan_create_workspace() {
    let (_ctx, _tmp, mut app, mirror_pid) = setup_away_fit_mirror("away-no-orphan-ws.db");
    let ws_count_before = app.board.workspaces.len();

    app.workspace_creates.push(mirror_pid);
    app.apply_pending_workspace_changes();

    assert_eq!(app.board.workspaces.len(), ws_count_before);
    assert!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().is_empty());
}

#[test]
fn create_panel_matches_home_preset_by_exact_name_and_kind_without_leaking_args_or_ssh() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Work");
    let ws_local = app.board.workspace(ws).expect("ws").local_id.clone();

    let mk_ssh = |name: &str, host: &str| PresetConfig {
        name: name.into(),
        alias: None,
        kind: PanelKind::Ssh,
        command: None,
        args: Vec::new(),
        resume: horizon_core::PanelResume::Fresh,
        ssh_connection: Some(SshConnection {
            host: host.into(),
            ..SshConnection::default()
        }),
    };
    app.presets = vec![
        mk_ssh("dev-box", "10.0.0.1"),
        mk_ssh("prod-box", "10.0.0.2"),
        PresetConfig {
            name: "Claude Auto".into(),
            alias: None,
            kind: PanelKind::Claude,
            command: Some("claude".into()),
            args: vec!["--permission-mode".into(), "auto".into()],
            resume: horizon_core::PanelResume::Fresh,
            ssh_connection: None,
        },
    ];

    // 1. Exact SSH preset match selects prod-box (not the first SSH preset dev-box).
    let prod_opts = app
        .resolve_create_panel_options(&SyncCreatePanelAction {
            workspace_id: ws_local.clone(),
            kind: SyncPanelKind::Ssh as i32,
            name: "prod-box".into(),
            cwd: String::new(),
            command: String::new(),
            browser_engine: 0,
        })
        .expect("prod-box preset");
    assert_eq!(
        prod_opts.ssh_connection.as_ref().map(|c| c.host.as_str()),
        Some("10.0.0.2")
    );

    // 2. Unknown SSH preset name returns TargetMissing and spawns nothing.
    let (oc, _) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::CreatePanel(SyncCreatePanelAction {
                workspace_id: ws_local.clone(),
                kind: SyncPanelKind::Ssh as i32,
                name: "staging-box".into(),
                cwd: String::new(),
                command: String::new(),
                browser_engine: 0,
            })),
        },
    );
    assert_eq!(oc, SyncInputOutcome::TargetMissing);
    assert!(app.board.panels.is_empty());

    // 3. Preset args apply on exact match, but never leak to a different name or custom command.
    let exact_claude = app
        .resolve_create_panel_options(&SyncCreatePanelAction {
            workspace_id: ws_local.clone(),
            kind: SyncPanelKind::Claude as i32,
            name: "Claude Auto".into(),
            cwd: String::new(),
            command: String::new(),
            browser_engine: 0,
        })
        .expect("exact claude");
    assert_eq!(exact_claude.args, vec!["--permission-mode", "auto"]);

    let other_name = app
        .resolve_create_panel_options(&SyncCreatePanelAction {
            workspace_id: ws_local.clone(),
            kind: SyncPanelKind::Claude as i32,
            name: "Claude Safe".into(),
            cwd: String::new(),
            command: String::new(),
            browser_engine: 0,
        })
        .expect("other claude");
    assert!(other_name.args.is_empty());

    let custom_cmd = app
        .resolve_create_panel_options(&SyncCreatePanelAction {
            workspace_id: ws_local,
            kind: SyncPanelKind::Claude as i32,
            name: "Claude Auto".into(),
            cwd: String::new(),
            command: "my-claude".into(),
            browser_engine: 0,
        })
        .expect("custom cmd");
    assert!(custom_cmd.args.is_empty());
    assert_eq!(custom_cmd.command.as_deref(), Some("my-claude"));
}

#[test]
fn home_catalog_publishes_workspace_layout_preset_and_republishes_on_change() {
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Work");
    app.board.arrange_workspace(ws, WorkspaceLayout::Rows);

    let first = app.next_sync_catalog().expect("initial catalog");
    assert_eq!(first.workspaces[0].layout, SyncWorkspaceLayoutPreset::Rows as i32);
    assert!(app.next_sync_catalog().is_none(), "unchanged catalog skips republish");

    assert!(app.board.clear_workspace_layout(ws));
    let second = app.next_sync_catalog().expect("clearing preset must republish");
    assert_eq!(second.workspaces[0].layout, SyncWorkspaceLayoutPreset::Default as i32);

    app.board.arrange_workspace(ws, WorkspaceLayout::Grid);
    let third = app.next_sync_catalog().expect("arranging preset must republish");
    assert_eq!(third.workspaces[0].layout, SyncWorkspaceLayoutPreset::Grid as i32);
}

#[test]
fn home_exec_arrange_workspace_and_move_panel_preserve_preset() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Work");
    let ws_local = app.board.workspace(ws).expect("ws").local_id.clone();
    let p1 = app.board.create_panel(PanelOptions::default(), ws).expect("p1");
    let p2 = app.board.create_panel(PanelOptions::default(), ws).expect("p2");
    let p1_local = app.board.panel(p1).expect("p1").local_id.clone();

    let (oc, _) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::ArrangeWorkspace(SyncArrangeWorkspaceAction {
                workspace_id: ws_local.clone(),
                layout: SyncWorkspaceLayoutPreset::Columns as i32,
            })),
        },
    );
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert_eq!(app.board.workspace_layout_value(ws), Some(WorkspaceLayout::Columns));

    let p2_pos = app.board.panel(p2).expect("p2").layout.position;
    let (oc, _) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::MovePanel(SyncMovePanelAction {
                panel_id: p1_local,
                target_workspace_id: String::new(),
                position_x: p2_pos[0],
                position_y: p2_pos[1],
                width: 0.0,
                height: 0.0,
            })),
        },
    );
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert_eq!(app.board.workspace_layout_value(ws), Some(WorkspaceLayout::Columns));
    assert_eq!(app.board.workspace(ws).expect("ws").panels, vec![p2, p1]);

    // Switching back to Default clears the preset.
    let (oc, _) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::ArrangeWorkspace(SyncArrangeWorkspaceAction {
                workspace_id: ws_local,
                layout: SyncWorkspaceLayoutPreset::Default as i32,
            })),
        },
    );
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert_eq!(app.board.workspace_layout_value(ws), None);

    // Unknown workspace returns TargetMissing.
    let (oc, _) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::ArrangeWorkspace(SyncArrangeWorkspaceAction {
                workspace_id: "missing-ws".into(),
                layout: SyncWorkspaceLayoutPreset::Grid as i32,
            })),
        },
    );
    assert_eq!(oc, SyncInputOutcome::TargetMissing);
}

#[test]
fn away_mirror_workspace_reflects_home_preset_and_gates_arrange_by_role() {
    let (_ctx, _tmp, mut app, mirror_pid) = setup_away_fit_mirror("away-arrange.db");
    let mirror_ws = app.board.panel_workspace_id(mirror_pid).expect("mirror ws");

    // Reconcile a summary carrying Rows preset onto the mirror workspace.
    let sum = SyncBoardSummary {
        store_id: "store-1".into(),
        nodes: vec![SyncNodeSummary {
            node_id: "home-node".into(),
            display_name: "Home".into(),
            online: true,
            ..Default::default()
        }],
        workspaces: vec![SyncWorkspaceSummary {
            node_id: "home-node".into(),
            workspace_id: "ws-1".into(),
            name: "Work".into(),
            layout: SyncWorkspaceLayoutPreset::Rows as i32,
            ..Default::default()
        }],
        panels: vec![SyncPanelSummary {
            node_id: "home-node".into(),
            panel_id: "p-1".into(),
            workspace_id: "ws-1".into(),
            name: "Shell".into(),
            kind: SyncPanelKind::Shell as i32,
            rows: 24,
            cols: 80,
            position_x: 40.0,
            position_y: 40.0,
            width: 600.0,
            height: 400.0,
            ..Default::default()
        }],
        ..Default::default()
    };
    let wake: horizon_core::OutputWake = Arc::new(|_| {});
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    assert_eq!(app.board.workspace_layout_value(mirror_ws), Some(WorkspaceLayout::Rows));

    // Full role: can_arrange is true; try_remote_arrange_workspace queues action without mutating local mirror.
    app.template_config.sync.role = horizon_core::sync::SyncRole::Full;
    assert!(app.workspace_can_arrange_panels(mirror_ws));
    assert!(app.try_remote_arrange_workspace(mirror_ws, Some(WorkspaceLayout::Grid)));
    assert_eq!(
        app.board.workspace_layout_value(mirror_ws),
        Some(WorkspaceLayout::Rows),
        "away mirror must wait for home summary instead of rearranging locally"
    );
    assert_eq!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().len(), 1);

    // View & approve role: can_arrange is false; try_remote_arrange_workspace sends nothing and does not mutate.
    app.template_config.sync.role = horizon_core::sync::SyncRole::ViewAndApprove;
    assert!(!app.workspace_can_arrange_panels(mirror_ws));
    assert!(app.try_remote_arrange_workspace(mirror_ws, Some(WorkspaceLayout::Columns)));
    assert_eq!(app.board.workspace_layout_value(mirror_ws), Some(WorkspaceLayout::Rows));
    assert_eq!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().len(), 1);
}

#[test]
fn home_workspace_picker_result_creates_workspace_with_chosen_path() {
    use std::path::PathBuf;

    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let auth = SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef");
    let cfg = SyncSubscriberConfig::new(
        "ws://127.0.0.1:9/sync",
        auth,
        tmp.path().join("home-picker-result.db"),
        "away-1",
        "Away",
        SyncDeviceRole::Full,
    );
    app.sync.pub_sub.1 = Some(SyncSubscriber::start(cfg).expect("sub"));
    app.template_config.sync.set_device_role(SyncDeviceRole::Full);

    let mut node = SyncNodeSummary::default();
    (node.node_id, node.display_name, node.online) = ("home-node".into(), "Home".into(), true);
    let mut rws = SyncWorkspaceSummary::default();
    (rws.node_id, rws.workspace_id, rws.name) = ("home-node".into(), "ws-home".into(), "Work".into());
    let sum = SyncBoardSummary {
        store_id: "store-1".into(),
        board_rev: 1,
        nodes: vec![node],
        workspaces: vec![rws],
        panels: Vec::new(),
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    app.sync.cached_summary = Some(sum.clone());
    app.sync_board_mode_after_reconcile(&ctx, "away-1", &sum);

    let chosen = PathBuf::from("/home/demo/parking-web");
    let ws_count_before = app.board.workspaces.len();
    app.execute_dir_picker_result(
        &ctx,
        Some(&chosen),
        crate::dir_picker::DirPickerPurpose::HomeWorkspace {
            node_id: "home-node".into(),
        },
    );

    assert_eq!(app.board.workspaces.len(), ws_count_before);
    let recs = app.sync.pub_sub.1.as_ref().expect("sub").input_records();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].target_node_id, "home-node");
    assert!(recs[0].target_panel_id.is_empty());
}
