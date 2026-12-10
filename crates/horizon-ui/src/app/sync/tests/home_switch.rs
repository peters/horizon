use egui::accesskit::Role;
use horizon_core::sync::{SavedHome, SyncMode, SyncPanelKind, SyncRole};

use super::super::board_mode::BoardViewMode;
use super::super::ui::chip::ChipGlyph;
use super::super::ui::state::{
    REFUSED_PAIRING_CODE_TEXT, REMOVED_DEVICE_TEXT, SyncControlState, awaiting_home_canvas_text,
};
use super::super::*;
use super::{attach_stub_subscriber, mk_node, mk_panel, mk_ws};
use crate::app::test_support::{raw_input, test_app};
use crate::test_egui::DiscardTextures;

fn configure_two_saved_homes(app: &mut HorizonApp) {
    app.template_config.sync.enabled = true;
    app.template_config.sync.guided_setup = true;
    app.template_config.sync.mode = SyncMode::Away;
    app.template_config.sync.homes = vec![
        SavedHome {
            id: "home-a".into(),
            name: "alpha-home".into(),
            address: "127.0.0.1:41971".into(),
            role: SyncRole::Full,
            paired_at_ms: 1_000,
            last_used_ms: 2_000,
        },
        SavedHome {
            id: "home-b".into(),
            name: "beta-home".into(),
            address: "127.0.0.1:41972".into(),
            role: SyncRole::Full,
            paired_at_ms: 1_000,
            last_used_ms: 1_500,
        },
    ];
    app.template_config.sync.active_home_id = Some("home-a".into());
}

fn summary_with_ws(node_id: &str, node_name: &str, ws_id: &str, ws_name: &str, online: bool) -> SyncBoardSummary {
    SyncBoardSummary {
        store_id: format!("store-{node_id}"),
        board_rev: 1,
        nodes: vec![mk_node(node_id, node_name, online)],
        workspaces: vec![mk_ws(node_id, ws_id, ws_name, 0, [0.0, 0.0], 1)],
        panels: vec![mk_panel(
            (node_id, ws_id, "p1"),
            "shell",
            SyncPanelKind::Shell,
            0,
            ([20.0, 60.0], [520.0, 340.0]),
        )],
        machines: Vec::new(),
        agent_models: Vec::new(),
    }
}

fn deliver_summary(app: &mut HorizonApp, ctx: &Context, sum: &SyncBoardSummary) {
    let wake = app.output_wake.clone();
    let _ = app.sync.reconcile(&app.template_config, sum, &mut app.board, &wake);
    app.sync.cached_summary = Some(sum.clone());
    app.sync_board_mode_after_reconcile(ctx, "dev-away", sum);
}

fn popover_radio_states(ctx: &Context, app: &mut HorizonApp) -> Vec<(String, bool)> {
    ctx.enable_accesskit();
    app.sync.flags[3] = true;
    app.sync.draft.popover_view = ui::popover::SyncPopoverView::ConnectedAway;
    let out = ctx
        .run_ui(raw_input([1200.0, 800.0], None), |ui| {
            app.render_toolbar(ui.ctx());
            app.render_sync_popover(ui.ctx());
        })
        .discard_textures();
    let Some(update) = out.platform_output.accesskit_update else {
        return Vec::new();
    };
    update
        .nodes
        .into_iter()
        .filter_map(|(_, node)| {
            (node.role() == Role::RadioButton).then(|| {
                let label = node.label().unwrap_or_default().to_string();
                let selected = node.toggled() == Some(egui::accesskit::Toggled::True);
                (label, selected)
            })
        })
        .collect()
}

#[test]
fn switching_from_home_a_to_b_never_passes_through_local_and_shows_connecting_state() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let local_ws = app.board.create_workspace("Local Notes");
    configure_two_saved_homes(&mut app);
    attach_stub_subscriber(&mut app, &tmp, "switch-a-to-b");

    let sum_a = summary_with_ws("node-a", "alpha-home", "ws-a", "Alpha Work", true);
    deliver_summary(&mut app, &ctx, &sum_a);
    assert_eq!(app.board_view_mode(), &BoardViewMode::RemoteNode("node-a".into()));
    assert!(!app.sync.is_local_board_mode());

    // Choose home B while A is shown.
    app.select_saved_sync_home("home-b", &ctx);

    // Every frame before B's live summary stays out of Local mode.
    for _ in 0..3 {
        assert!(!app.sync.is_local_board_mode());
        assert!(!app.is_workspace_visible_in_board_mode(local_ws));
        assert!(!app.welcome_page_visible());

        let (state, _) = app.sync_control_state();
        assert_eq!(state, SyncControlState::Connecting);
        let chip = app.sync_toolbar_chip(&state);
        assert_eq!(chip.glyph, ChipGlyph::Server);
        assert_eq!(chip.title, "beta-home");
        assert_eq!(
            chip.status.as_ref().map(|s| s.text.as_str()),
            Some("Connecting\u{2026}")
        );
        assert_eq!(
            app.awaiting_home_canvas_status().as_deref(),
            Some("Connecting to beta-home\u{2026}")
        );

        let radios = popover_radio_states(&ctx, &mut app);
        assert!(
            radios
                .iter()
                .any(|(label, sel)| label == "Show the board of beta-home" && *sel),
            "beta-home row must be selected: {radios:?}"
        );
        assert!(
            radios
                .iter()
                .any(|(label, sel)| label == "Show the Local board" && !*sel),
            "Local row must not be selected: {radios:?}"
        );
    }

    // B's first live summary arrives with a workspace once B's subscriber is active.
    attach_stub_subscriber(&mut app, &tmp, "switch-a-to-b-next");
    let sum_b = summary_with_ws("node-b", "beta-home", "ws-b", "Beta Work", true);
    deliver_summary(&mut app, &ctx, &sum_b);
    assert_eq!(app.board_view_mode(), &BoardViewMode::RemoteNode("node-b".into()));
    assert!(app.sync.board_mode.awaiting_home.is_none());
    assert!(!app.sync.is_local_board_mode());
    assert!(!app.is_workspace_visible_in_board_mode(local_ws));
    let ws_b = app.sync.ws_map[&("node-b".into(), "ws-b".into())];
    assert!(app.is_workspace_visible_in_board_mode(ws_b));
    assert!(app.awaiting_home_canvas_status().is_none());

    app.shutdown_sync_for_test();
}

#[test]
fn switching_to_zero_workspace_home_still_enters_remote_board_mode() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let local_ws = app.board.create_workspace("Local Notes");
    configure_two_saved_homes(&mut app);
    attach_stub_subscriber(&mut app, &tmp, "switch-zero-ws");

    let sum_a = summary_with_ws("node-a", "alpha-home", "ws-a", "Alpha Work", true);
    deliver_summary(&mut app, &ctx, &sum_a);
    assert_eq!(app.board_view_mode(), &BoardViewMode::RemoteNode("node-a".into()));

    app.select_saved_sync_home("home-b", &ctx);
    assert!(!app.sync.is_local_board_mode());

    let empty_b = SyncBoardSummary {
        store_id: "store-b".into(),
        board_rev: 1,
        nodes: vec![mk_node("node-b", "beta-home", true)],
        workspaces: Vec::new(),
        panels: Vec::new(),
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    deliver_summary(&mut app, &ctx, &empty_b);

    assert_eq!(app.board_view_mode(), &BoardViewMode::RemoteNode("node-b".into()));
    assert!(app.sync.board_mode.awaiting_home.is_none());
    assert!(!app.sync.is_local_board_mode());
    assert!(!app.is_workspace_visible_in_board_mode(local_ws));
    assert!(matches!(
        app.welcome_target(),
        Some(crate::app::welcome::WelcomeTarget::Home { node_id: "node-b", .. })
    ));
    assert!(app.awaiting_home_canvas_status().is_none());

    app.shutdown_sync_for_test();
}

#[test]
fn choosing_local_while_awaiting_shows_local_and_clears_awaiting() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let local_ws = app.board.create_workspace("Local Notes");
    configure_two_saved_homes(&mut app);
    attach_stub_subscriber(&mut app, &tmp, "switch-cancel-local");

    let sum_a = summary_with_ws("node-a", "alpha-home", "ws-a", "Alpha Work", true);
    deliver_summary(&mut app, &ctx, &sum_a);

    app.select_saved_sync_home("home-b", &ctx);
    assert_eq!(app.sync.board_mode.awaiting_home.as_deref(), Some("home-b"));
    assert!(!app.sync.is_local_board_mode());

    app.switch_board_view_mode(&ctx, BoardViewMode::Local);
    assert!(app.sync.is_local_board_mode());
    assert!(app.sync.board_mode.awaiting_home.is_none());
    assert!(app.is_workspace_visible_in_board_mode(local_ws));
    assert_eq!(app.board.active_workspace, Some(local_ws));
    assert!(app.awaiting_home_canvas_status().is_none());

    // A later summary from B does not pull the window away from Local.
    let sum_b = summary_with_ws("node-b", "beta-home", "ws-b", "Beta Work", true);
    deliver_summary(&mut app, &ctx, &sum_b);
    assert!(app.sync.is_local_board_mode());
    assert!(app.is_workspace_visible_in_board_mode(local_ws));

    app.shutdown_sync_for_test();
}

#[test]
fn connection_failure_while_awaiting_stays_on_chosen_home_and_shows_error_status() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let local_ws = app.board.create_workspace("Local Notes");
    configure_two_saved_homes(&mut app);
    attach_stub_subscriber(&mut app, &tmp, "switch-failure");

    let sum_a = summary_with_ws("node-a", "alpha-home", "ws-a", "Alpha Work", true);
    deliver_summary(&mut app, &ctx, &sum_a);

    app.select_saved_sync_home("home-b", &ctx);
    app.sync.flags[0] = false;
    attach_stub_subscriber(&mut app, &tmp, "switch-failure-b");

    // An offline cached summary (or unreachable subscriber) keeps awaiting_home and never falls back to Local.
    let offline_b = summary_with_ws("node-b", "beta-home", "ws-b", "Beta Work", false);
    deliver_summary(&mut app, &ctx, &offline_b);
    assert!(!app.sync.is_local_board_mode());
    assert!(!app.is_workspace_visible_in_board_mode(local_ws));
    assert_eq!(app.sync.board_mode.awaiting_home.as_deref(), Some("home-b"));

    let (state, _) = app.sync_control_state();
    let chip = app.sync_toolbar_chip(&state);
    assert_eq!(chip.glyph, ChipGlyph::Server);
    assert_eq!(chip.title, "beta-home");
    match &state {
        SyncControlState::HomeOffline { home_name } => {
            assert_eq!(home_name, "beta-home");
            assert_eq!(chip.status.as_ref().map(|s| s.text.as_str()), Some("Offline"));
        }
        SyncControlState::Unreachable { home_name } => {
            assert_eq!(home_name, "beta-home");
            assert_eq!(chip.status.as_ref().map(|s| s.text.as_str()), Some("Not reachable"));
        }
        other => panic!("expected HomeOffline or Unreachable for beta-home, got {other:?}"),
    }
    let canvas_line = app.awaiting_home_canvas_status().expect("canvas status line");
    assert!(
        canvas_line == "beta-home is offline" || canvas_line == "Cannot reach beta-home",
        "unexpected canvas status: {canvas_line}"
    );

    // A direct error (such as missing token / removed device) also stays out of Local.
    app.sync.cached_summary = None;
    app.sync.status_error = Some(REMOVED_DEVICE_TEXT.into());
    let (err_state, _) = app.sync_control_state();
    assert!(!app.sync.is_local_board_mode());
    let err_chip = app.sync_toolbar_chip(&err_state);
    assert_ne!(err_chip.title, "Local");
    assert_eq!(err_chip.status.as_ref().map(|s| s.text.as_str()), Some("Error"));
    assert_eq!(app.awaiting_home_canvas_status().as_deref(), Some(REMOVED_DEVICE_TEXT));

    // Pure status-text mapping covers every awaiting/failure state.
    assert_eq!(
        awaiting_home_canvas_text(&SyncControlState::Connecting, "beta-home"),
        "Connecting to beta-home\u{2026}"
    );
    assert_eq!(
        awaiting_home_canvas_text(
            &SyncControlState::HomeOffline {
                home_name: "beta-home".into()
            },
            "beta-home"
        ),
        "beta-home is offline"
    );
    assert_eq!(
        awaiting_home_canvas_text(
            &SyncControlState::Unreachable {
                home_name: "beta-home".into()
            },
            "beta-home"
        ),
        "Cannot reach beta-home"
    );
    assert_eq!(
        awaiting_home_canvas_text(&SyncControlState::RefusedPairingCode, "beta-home"),
        REFUSED_PAIRING_CODE_TEXT
    );
    assert_eq!(
        awaiting_home_canvas_text(&SyncControlState::RemovedDevice, "beta-home"),
        REMOVED_DEVICE_TEXT
    );

    app.shutdown_sync_for_test();
}

#[test]
fn rapid_switch_a_to_b_to_a_never_enters_local_and_ends_on_a() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let local_ws = app.board.create_workspace("Local Notes");
    configure_two_saved_homes(&mut app);
    attach_stub_subscriber(&mut app, &tmp, "switch-rapid");

    let sum_a = summary_with_ws("node-a", "alpha-home", "ws-a", "Alpha Work", true);
    deliver_summary(&mut app, &ctx, &sum_a);
    assert_eq!(app.board_view_mode(), &BoardViewMode::RemoteNode("node-a".into()));

    // Switch A -> B -> A before any summary arrives.
    app.select_saved_sync_home("home-b", &ctx);
    assert!(!app.sync.is_local_board_mode());
    assert_eq!(app.sync.board_mode.awaiting_home.as_deref(), Some("home-b"));

    app.select_saved_sync_home("home-a", &ctx);
    assert!(!app.sync.is_local_board_mode());
    assert!(!app.is_workspace_visible_in_board_mode(local_ws));
    assert_eq!(app.sync.board_mode.awaiting_home.as_deref(), Some("home-a"));
    let chip = app.sync_toolbar_chip(&app.sync_control_state().0);
    assert_eq!(chip.title, "alpha-home");
    assert_eq!(
        chip.status.as_ref().map(|s| s.text.as_str()),
        Some("Connecting\u{2026}")
    );

    attach_stub_subscriber(&mut app, &tmp, "switch-rapid-a");
    deliver_summary(&mut app, &ctx, &sum_a);
    assert_eq!(app.board_view_mode(), &BoardViewMode::RemoteNode("node-a".into()));
    assert!(app.sync.board_mode.awaiting_home.is_none());
    assert!(!app.sync.is_local_board_mode());
    let ws_a = app.sync.ws_map[&("node-a".into(), "ws-a".into())];
    assert!(app.is_workspace_visible_in_board_mode(ws_a));

    app.shutdown_sync_for_test();
}

#[test]
fn multi_node_summary_resolves_awaiting_home_by_saved_name() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    configure_two_saved_homes(&mut app);
    attach_stub_subscriber(&mut app, &tmp, "switch-multi-node");

    app.select_saved_sync_home("home-b", &ctx);
    let multi = SyncBoardSummary {
        store_id: "store-multi".into(),
        board_rev: 1,
        nodes: vec![
            mk_node("node-other", "other-home", true),
            mk_node("node-b", "beta-home", true),
        ],
        workspaces: vec![mk_ws("node-other", "ws-other", "Other", 0, [0.0, 0.0], 0)],
        panels: Vec::new(),
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    deliver_summary(&mut app, &ctx, &multi);

    assert_eq!(app.board_view_mode(), &BoardViewMode::RemoteNode("node-b".into()));
    assert!(app.sync.board_mode.awaiting_home.is_none());

    app.shutdown_sync_for_test();
}
