use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::machine_watch::{
    MachineWatchLink, MachineWatchSnapshot, MachineWatchState, WatchedAgent, WatchedAgentState, WatchedSession,
};
use horizon_core::sync::{
    SyncAttention, SyncBoardAction, SyncBoardActionKind, SyncBoardSummary, SyncDeviceRole, SyncFitPanelAction,
    SyncInputOutcome, SyncNodeSummary, SyncOpenMachinePanelAction, SyncPanelKind, SyncPanelSummary, SyncSubscriber,
    SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{
    MachineFacts, PanelKind, PanelOptions, RemoteHost, RemoteHostCatalog, RemoteHostSources, RemoteHostStatus,
    SshConnection,
};

use super::fit_lease::{FIT_LEASE_RENEW_INTERVAL, FIT_LEASE_TTL};
use crate::app::test_support::test_app;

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
            ssh_config: false,
            tailscale: false,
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
            task: None,
            started_at_millis: None,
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
    assert_eq!(m.name, "gpu-box");
    assert_eq!(m.provider, "RunPod");
    assert_eq!(m.size, "NVIDIA A40");
    assert_eq!(m.place, "EU-SE-1");
    assert_eq!(m.price_per_hour, "$0.59/h");
    assert_eq!(m.folder, "/workspace/repo");
    assert_eq!(m.status, "connected");
    assert_eq!(m.sessions.len(), 1);
    assert_eq!(m.sessions[0].session, "train_1");
    assert_eq!(m.sessions[0].attention, SyncAttention::NeedsYou as i32);
    assert_eq!(m.sessions[0].agent_kind, SyncPanelKind::Codex as i32);

    // Security invariant: SSH target/credentials must never appear in published metadata.
    let debug_repr = format!("{m:?}");
    for secret in ["10.99.0.42", "2222", "secret-user", "id_secret", "bastion.internal"] {
        assert!(
            !debug_repr.contains(secret),
            "secret leaked into SyncMachineSummary: {secret}"
        );
    }
}

#[test]
fn home_executes_open_machine_panel_for_registered_machine_and_rejects_unknown() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Cloud");
    let ws_local = app.board.workspace(ws).expect("ws").local_id.clone();
    let mut host = sample_registered_host("gpu-box");
    host.ssh_connection.host = "127.0.0.1".into();
    host.ssh_connection.port = Some(1);
    app.remote_hosts_catalog = RemoteHostCatalog {
        hosts: vec![host],
        refreshed_at: None,
    };

    let (missing, _) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::OpenMachinePanel(SyncOpenMachinePanelAction {
                machine_name: "unknown-box".into(),
                session: String::new(),
                preset: "shell".into(),
                folder: String::new(),
                workspace_id: ws_local.clone(),
            })),
        },
    );
    assert_eq!(missing, SyncInputOutcome::TargetMissing);

    let (opened, detail) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::OpenMachinePanel(SyncOpenMachinePanelAction {
                machine_name: "gpu-box".into(),
                session: "work_1".into(),
                preset: "shell".into(),
                folder: String::new(),
                workspace_id: ws_local,
            })),
        },
    );
    assert_eq!(opened, SyncInputOutcome::Delivered, "{detail}");
    assert_eq!(app.board.panels.len(), 1);
    assert_eq!(app.board.panels[0].kind, PanelKind::Ssh);
    assert_eq!(app.board.panels[0].machine(), Some("gpu-box"));
    assert_eq!(app.board.panels[0].machine_session(), Some("work_1"));
    app.board.shutdown_terminal_panels();
}

fn term_size(app: &crate::app::HorizonApp, pid: horizon_core::PanelId) -> Option<(u16, u16)> {
    app.board
        .panel(pid)
        .and_then(|p| p.terminal())
        .map(|t| (t.rows(), t.cols()))
}

fn mk_sub(tmp: &tempfile::TempDir, db: &str, role: SyncDeviceRole) -> SyncSubscriber {
    let auth = SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef");
    let cfg = SyncSubscriberConfig::new(
        "ws://127.0.0.1:9/sync",
        auth,
        tmp.path().join(db),
        "away-1",
        "Away",
        role,
    );
    SyncSubscriber::start(cfg).expect("sub")
}

fn setup_away_fit_mirror(
    db_name: &str,
) -> (
    Context,
    tempfile::TempDir,
    crate::app::HorizonApp,
    horizon_core::PanelId,
) {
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
    let (oc, _) = app.exec_fit_panel(
        "away-1",
        &SyncFitPanelAction {
            panel_id: local_id.clone(),
            rows: 42,
            cols: 132,
            release: false,
        },
        t0,
    );
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert!(app.sync.has_active_home_fit_lease(pid));
    assert_eq!(term_size(&app, pid), Some((42, 132)));

    // Second fit update preserves original (24, 80).
    let (oc, _) = app.exec_fit_panel(
        "away-1",
        &SyncFitPanelAction {
            panel_id: local_id.clone(),
            rows: 36,
            cols: 100,
            release: false,
        },
        t0 + Duration::from_secs(5),
    );
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert_eq!(term_size(&app, pid), Some((36, 100)));

    // Local resize-commit while a home fit lease is active must not override the leased grid.
    assert!(!app.commit_local_terminal_resize(pid, 24, 80, 8, 17));
    assert_eq!(term_size(&app, pid), Some((36, 100)));

    // Release restores original (24, 80).
    let (oc, _) = app.exec_fit_panel(
        "away-1",
        &SyncFitPanelAction {
            panel_id: local_id.clone(),
            rows: 0,
            cols: 0,
            release: true,
        },
        t0 + Duration::from_secs(10),
    );
    assert_eq!(oc, SyncInputOutcome::Delivered);
    assert!(!app.sync.has_active_home_fit_lease(pid));
    assert_eq!(term_size(&app, pid), Some((24, 80)));

    // Lease expiry also restores original (24, 80).
    let _ = app.exec_fit_panel(
        "away-1",
        &SyncFitPanelAction {
            panel_id: local_id,
            rows: 50,
            cols: 140,
            release: false,
        },
        t0,
    );
    assert!(app.expire_home_fit_leases(t0 + FIT_LEASE_TTL + Duration::from_secs(1)));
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
    app.sync.pub_sub.1 = None;
    assert!(app.renew_away_fit_leases(t_due + FIT_LEASE_RENEW_INTERVAL));
    assert!(!app.sync.is_away_panel_fitted(mirror_pid));
}
