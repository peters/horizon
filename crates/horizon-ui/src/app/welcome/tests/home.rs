//! Tests for the first start page on an empty synced home board.

use std::time::Instant;

use egui::Context;
use horizon_core::sync::{
    SyncBoardSummary, SyncDeviceRole, SyncNodeSummary, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig,
    SyncWorkspaceSummary,
};
use horizon_core::{PanelKind, PanelResume, PresetConfig};

use super::{frame_shapes_at, frame_texts_at, tile_rects, tiles_app};
use crate::app::sync::BoardViewMode;
use crate::app::welcome::WelcomeTile;
use crate::app::welcome::home_start::HOME_START_TIMEOUT;
use crate::dir_picker::{DirPicker, DirPickerPurpose};

fn local_page_with_hidden_home() -> (tempfile::TempDir, Context, crate::app::HorizonApp) {
    let (tmp, ctx, mut app) = setup_empty_home(SyncDeviceRole::Full, true);
    ctx.enable_accesskit();
    let summary = summary_with_workspace("home-studio", "Studio", "ws-1", "Workspace 1");
    app.reconcile_summary_for_test(&ctx, "away-1", &summary);
    app.switch_board_view_mode(&ctx, BoardViewMode::Local);
    assert_eq!(app.board.workspaces.len(), 1);
    assert!(app.welcome_page_visible());
    (tmp, ctx, app)
}

#[test]
fn local_browser_click_leaves_the_hidden_home_unchanged() {
    let (_tmp, mut ctx, mut app) = local_page_with_hidden_home();
    assert!(super::press_tile(&mut ctx, &mut app, WelcomeTile::Browser));
    assert_eq!(app.sync.test_input_record_count(), 0);
    assert_eq!(app.board.panels.len(), 1);
    let panel = &app.board.panels[0];
    assert_eq!(panel.kind, PanelKind::Browser);
    assert!(app.is_panel_visible_in_board_mode(panel.id));
    assert_eq!(app.board.active_workspace, Some(panel.workspace_id));
}

#[test]
fn local_agent_click_asks_for_a_local_folder_with_a_hidden_home() {
    let (tmp, mut ctx, mut app) = local_page_with_hidden_home();
    let folder = super::programs_folder(&tmp);
    super::install_program(&folder, "codex");
    app.presets = super::first_start_presets(&folder);
    assert!(super::press_tile(&mut ctx, &mut app, WelcomeTile::Agents));
    assert_eq!(app.board.workspaces.len(), 2);
    assert_eq!(super::asked_preset(&ctx, &mut app), "Codex");
    let Some(DirPickerPurpose::AddPanel { workspace_id, .. }) = app.dir_picker.as_ref().and_then(DirPicker::purpose)
    else {
        panic!("missing local folder picker");
    };
    assert!(app.is_workspace_visible_in_board_mode(*workspace_id));
    assert_eq!(app.sync.test_input_record_count(), 0);
}

#[test]
fn a_pending_local_start_cannot_follow_a_switch_to_the_home() {
    let (tmp, ctx, mut app) = local_page_with_hidden_home();
    app.presets = super::first_start_presets(&super::programs_folder(&tmp));
    app.presets.retain(|preset| preset.kind.is_agent());
    app.start_welcome_tile(&ctx, WelcomeTile::Agents);
    app.switch_board_view_mode(&ctx, BoardViewMode::RemoteNode("home-studio".into()));
    app.settle_browser_host_io();
    assert!(app.dir_picker.is_none());
    assert!(app.board.panels.is_empty());
    assert_eq!(app.sync.test_input_record_count(), 0);
}

#[test]
fn local_agent_without_presets_opens_a_local_terminal_with_a_hidden_home() {
    let (_tmp, mut ctx, mut app) = local_page_with_hidden_home();
    app.presets.clear();
    assert!(super::press_tile(&mut ctx, &mut app, WelcomeTile::Agents));
    assert_eq!(app.sync.test_input_record_count(), 0);
    assert_eq!(app.board.panels.len(), 1);
    let panel = &app.board.panels[0];
    assert_eq!(panel.kind, PanelKind::Shell);
    assert!(app.is_panel_visible_in_board_mode(panel.id));
    let notice = app.attention.active_notice(Instant::now()).unwrap_or_default();
    assert!(notice.contains("Settings → Presets"), "{notice}");
    app.close_panel(panel.id);
}

fn empty_home_summary(node_id: &str, name: &str, online: bool) -> SyncBoardSummary {
    SyncBoardSummary {
        store_id: "store-1".into(),
        board_rev: 1,
        nodes: vec![SyncNodeSummary {
            node_id: node_id.into(),
            display_name: name.into(),
            color_idx: 0,
            online,
            last_seen_ms: 1_000,
            pending_restart: None,
            health: None,
            desktops: Vec::new(),
            ..SyncNodeSummary::default()
        }],
        workspaces: Vec::new(),
        panels: Vec::new(),
        machines: Vec::new(),
        agent_models: Vec::new(),
    }
}

fn summary_with_workspace(node_id: &str, name: &str, ws_id: &str, ws_name: &str) -> SyncBoardSummary {
    let mut sum = empty_home_summary(node_id, name, true);
    sum.board_rev = 2;
    sum.workspaces.push(SyncWorkspaceSummary {
        node_id: node_id.into(),
        workspace_id: ws_id.into(),
        name: ws_name.into(),
        ..SyncWorkspaceSummary::default()
    });
    sum
}

fn attach_stub_subscriber(app: &mut crate::app::HorizonApp, tmp: &tempfile::TempDir, name: &str) {
    let cfg = SyncSubscriberConfig::new(
        "ws://127.0.0.1:9/sync",
        SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef"),
        tmp.path().join(format!("{name}.db")),
        name,
        "L",
        SyncDeviceRole::Full,
    );
    app.sync
        .set_test_subscriber(SyncSubscriber::start(cfg).expect("stub subscriber"));
}

fn setup_empty_home(role: SyncDeviceRole, online: bool) -> (tempfile::TempDir, Context, crate::app::HorizonApp) {
    let (tmp, mut app) = tiles_app();
    let ctx = Context::default();
    attach_stub_subscriber(&mut app, &tmp, "home-welcome");
    app.template_config.sync.set_device_role(role);
    let summary = empty_home_summary("home-studio", "Studio", online);
    app.sync.set_cached_summary_for_test(summary);
    app.switch_board_view_mode(&ctx, BoardViewMode::RemoteNode("home-studio".into()));
    (tmp, ctx, app)
}

#[test]
fn test_link_on_home_selects_its_connection_page_and_requires_full_access() {
    let (_tmp, mut ctx, mut app) = setup_empty_home(SyncDeviceRole::Full, true);
    ctx.enable_accesskit();
    app.template_config.sync.enabled = true;
    app.template_config
        .sync
        .upsert_home(horizon_core::sync::SavedHome {
            id: "studio-home".into(),
            name: "Studio".into(),
            address: "100.64.0.10:8787".into(),
            role: horizon_core::sync::SyncRole::Full,
            paired_at_ms: 1000,
            last_used_ms: 2000,
        })
        .expect("home");
    assert!(app.template_config.sync.select_active_home("studio-home", 3000));
    assert!(super::press_named(&mut ctx, &mut app, "Test websites and apps"));
    assert_eq!(app.test_settings_target(), Some(false));
    assert_eq!(app.sync.test_input_record_count(), 0);
    let (_tmp, mut ctx, mut limited) = setup_empty_home(SyncDeviceRole::ViewAndApprove, true);
    ctx.enable_accesskit();
    assert!(!super::press_named(&mut ctx, &mut limited, "Test websites and apps"));
}

#[test]
fn visibility_rules_for_local_and_home_boards() {
    // Local empty board shows.
    let (_tmp_local, local_app) = tiles_app();
    assert!(local_app.welcome_page_visible());

    // Live empty home board shows (even when local board has workspaces).
    let (_tmp, ctx, mut app) = setup_empty_home(SyncDeviceRole::Full, true);
    let _local_ws = app.board.create_workspace("Local Notes");
    assert!(app.welcome_page_visible());

    // Home board with a workspace hides the page.
    let with_ws = summary_with_workspace("home-studio", "Studio", "ws-1", "Workspace 1");
    app.reconcile_summary_for_test(&ctx, "away-1", &with_ws);
    assert!(!app.welcome_page_visible());

    // Home offline hides the page.
    let (_tmp_off, _ctx_off, offline_app) = setup_empty_home(SyncDeviceRole::Full, false);
    assert!(!offline_app.welcome_page_visible());

    // Home connecting (no summary yet) hides the page.
    let (_tmp_conn, mut conn_app) = tiles_app();
    let ctx_conn = Context::default();
    conn_app.switch_board_view_mode(&ctx_conn, BoardViewMode::RemoteNode("home-studio".into()));
    assert!(!conn_app.welcome_page_visible());

    // A switch that waits for another home hides the page, also the Local one.
    let (_tmp_wait, mut wait_app) = tiles_app();
    wait_app.sync.set_awaiting_home_for_test("home-studio");
    assert!(!wait_app.welcome_page_visible());
}

#[test]
fn full_access_home_page_shows_three_tiles_no_home_card_no_pickup_and_home_shortcuts() {
    let (_tmp, ctx, mut app) = setup_empty_home(SyncDeviceRole::Full, true);

    let texts = frame_texts_at(&ctx, &mut app, [1200.0, 900.0]);
    assert!(
        texts.iter().any(|t| t == "What do you want to build on Studio?"),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|t| {
            t == "Your project files, agents and browsers stay on Studio. You can return from another device."
        }),
        "{texts:?}"
    );

    // Three tiles in the required order: Agents, Folder, Browser; no Machine tile.
    let action_positions: Vec<usize> = WelcomeTile::HOME
        .iter()
        .map(|tile| {
            texts
                .iter()
                .position(|t| t == tile.action())
                .unwrap_or_else(|| panic!("missing tile action {} in {texts:?}", tile.action()))
        })
        .collect();
    assert!(action_positions[0] < action_positions[1] && action_positions[1] < action_positions[2]);
    assert!(texts.iter().any(|t| t == "Switch computer"));
    assert!(
        !texts.iter().any(|t| t == WelcomeTile::Machine.action()),
        "Machine tile must not appear on a home board: {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t.contains("Use this computer as a home")),
        "home card must not appear on a home board: {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t.contains("Pick up where you left off")),
        "pickup list must not appear on a home board: {texts:?}"
    );

    // Footer shows only keys that work on a home board (Quick Nav), not New terminal or Remote Hosts.
    assert!(texts.iter().any(|t| t == "Quick Nav"), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "New terminal"), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "Remote Hosts"), "{texts:?}");

    // Three tiles sit in one row on a wide canvas and stack in one column on a narrow canvas.
    let wide_rects = tile_rects(&frame_shapes_at(&ctx, &mut app, [1200.0, 900.0]));
    assert_eq!(wide_rects.len(), 3);
    assert!((wide_rects[0].min.y - wide_rects[1].min.y).abs() <= 1.0);
    assert!((wide_rects[1].min.y - wide_rects[2].min.y).abs() <= 1.0);

    let narrow_rects = tile_rects(&frame_shapes_at(&ctx, &mut app, [600.0, 900.0]));
    assert_eq!(narrow_rects.len(), 3);
    assert!(narrow_rects[0].min.y < narrow_rects[1].min.y && narrow_rects[1].min.y < narrow_rects[2].min.y);

    // Cache reuses metrics on subsequent still frames.
    let layouts_before = app.welcome.layouts();
    let _ = frame_shapes_at(&ctx, &mut app, [600.0, 900.0]);
    assert_eq!(app.welcome.layouts(), layouts_before);
}

#[test]
fn view_and_approve_home_page_shows_notice_sentence_and_no_tiles() {
    let (_tmp, ctx, mut app) = setup_empty_home(SyncDeviceRole::ViewAndApprove, true);
    assert!(app.welcome_page_visible());

    let texts = frame_texts_at(&ctx, &mut app, [1200.0, 900.0]);
    assert!(texts.iter().any(|t| t == "Workspaces on Studio"), "{texts:?}");
    assert!(
        texts
            .iter()
            .any(|t| t == "Studio has no workspace yet. This device can view and approve only."),
        "{texts:?}"
    );
    for tile in WelcomeTile::ALL {
        assert!(
            !texts.iter().any(|t| t == tile.action()),
            "View & approve must not show tile {}: {texts:?}",
            tile.action()
        );
    }
    let rects = tile_rects(&frame_shapes_at(&ctx, &mut app, [1200.0, 900.0]));
    assert!(rects.is_empty(), "View & approve must paint zero tiles");
}

#[test]
fn folder_tile_on_home_opens_home_workspace_picker_for_that_node() {
    let (_tmp, ctx, mut app) = setup_empty_home(SyncDeviceRole::Full, true);
    app.start_welcome_tile(&ctx, WelcomeTile::Folder);
    assert!(matches!(
        app.dir_picker.as_ref().and_then(DirPicker::purpose),
        Some(DirPickerPurpose::HomeWorkspace { node_id }) if node_id == "home-studio"
    ));
}

#[test]
fn agents_tile_creates_workspace_then_panel_when_summary_arrives() {
    let (_tmp, ctx, mut app) = setup_empty_home(SyncDeviceRole::Full, true);
    app.presets = vec![
        PresetConfig {
            name: "Shell".into(),
            alias: None,
            kind: PanelKind::Shell,
            command: None,
            args: Vec::new(),
            resume: PanelResume::Fresh,
            ssh_connection: None,
        },
        PresetConfig {
            name: "Claude Code".into(),
            alias: None,
            kind: PanelKind::Claude,
            command: Some("claude".into()),
            args: Vec::new(),
            resume: PanelResume::Fresh,
            ssh_connection: None,
        },
    ];
    // A local workspace does not count toward the name of the first home workspace.
    let _local_ws = app.board.create_workspace("Local Notes");

    app.start_welcome_tile(&ctx, WelcomeTile::Agents);
    assert_eq!(app.sync.test_input_record_count(), 1, "CreateWorkspace sent");
    assert!(app.sync.pending_home_start.is_pending());

    // Workspace appears in board summary -> exactly one CreatePanel sent.
    let with_ws = summary_with_workspace("home-studio", "Studio", "ws-1", "Workspace 1");
    app.reconcile_summary_for_test(&ctx, "away-1", &with_ws);
    assert_eq!(
        app.sync.test_input_record_count(),
        2,
        "CreateWorkspace + CreatePanel sent"
    );
    let notice = app.attention.active_notice(Instant::now()).unwrap_or_default();
    assert!(notice.contains("No matching agent on this home"), "{notice}");
    assert!(notice.contains("Install an agent there"), "{notice}");
    assert!(!app.sync.pending_home_start.is_pending());
    assert!(app.sync_notice_text_for_test().is_none());
}

#[test]
fn a_second_tile_press_while_a_start_waits_sends_nothing() {
    let (_tmp, ctx, mut app) = setup_empty_home(SyncDeviceRole::Full, true);
    app.start_welcome_tile(&ctx, WelcomeTile::Agents);
    app.start_welcome_tile(&ctx, WelcomeTile::Browser);
    app.start_welcome_tile(&ctx, WelcomeTile::Agents);
    assert_eq!(app.sync.test_input_record_count(), 1, "only one CreateWorkspace sent");

    let with_ws = summary_with_workspace("home-studio", "Studio", "ws-1", "Workspace 1");
    app.reconcile_summary_for_test(&ctx, "away-1", &with_ws);
    assert_eq!(app.sync.test_input_record_count(), 2, "one CreatePanel sent");
}

#[test]
fn a_start_finds_its_workspace_after_the_user_leaves_the_home_board() {
    let (_tmp, ctx, mut app) = setup_empty_home(SyncDeviceRole::Full, true);
    app.start_welcome_tile(&ctx, WelcomeTile::Agents);
    assert_eq!(app.sync.test_input_record_count(), 1, "CreateWorkspace sent");

    app.switch_board_view_mode(&ctx, BoardViewMode::Local);
    let with_ws = summary_with_workspace("home-studio", "Studio", "ws-1", "Workspace 1");
    app.reconcile_summary_for_test(&ctx, "away-1", &with_ws);

    assert_eq!(
        app.sync.test_input_record_count(),
        2,
        "CreatePanel sent although the window shows Local"
    );
    assert!(app.attention.active_notice(Instant::now()).is_none());
    assert!(!app.sync.pending_home_start.is_pending());
    assert!(app.sync_notice_text_for_test().is_none());
}

#[test]
fn browser_tile_timeout_sets_sync_notice_and_sends_no_panel() {
    let (_tmp, ctx, mut app) = setup_empty_home(SyncDeviceRole::Full, true);
    app.start_welcome_tile(&ctx, WelcomeTile::Browser);
    assert_eq!(app.sync.test_input_record_count(), 1, "CreateWorkspace sent");

    // Advance past 15s without the workspace appearing.
    let expired = Instant::now() + HOME_START_TIMEOUT + std::time::Duration::from_secs(1);
    app.advance_pending_home_start(&ctx, expired, None);

    assert_eq!(
        app.sync.test_input_record_count(),
        1,
        "no CreatePanel sent after timeout"
    );
    assert!(!app.sync.pending_home_start.is_pending());
    assert_eq!(
        app.sync_notice_text_for_test(),
        Some("Studio did not create the workspace.")
    );
}
