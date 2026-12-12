use egui::{Pos2, Rect, Vec2};
use horizon_core::browser::BrowserPanelState;
use horizon_core::sync::{SyncPanelKind, SyncPanelSummary};
use horizon_core::{Panel, PanelContent, PanelKind, Terminal};

use super::super::*;
use super::{add_local_device, attach_stub_subscriber, mk_node, mk_panel, mk_ws};
use crate::app::test_support::test_app;
use crate::test_egui::DiscardTextures;

fn add_local_panel_kind(
    app: &mut HorizonApp,
    ws_id: WorkspaceId,
    id: u64,
    local_id: &str,
    name: &str,
    kind: PanelKind,
) -> PanelId {
    let (term, _) = Terminal::spawn_synced_mirror(24, 80, 1_000);
    let pid = PanelId(id);
    let mut panel = Panel::from_content(pid, ws_id, kind, PanelContent::Terminal(term));
    panel.local_id = local_id.into();
    let _ = panel.rename(name);
    app.board.panels.push(panel);
    app.board.workspace_mut(ws_id).expect("ws").add_panel(pid);
    pid
}

fn add_local_browser(
    app: &mut HorizonApp,
    ws_id: WorkspaceId,
    id: u64,
    local_id: &str,
    name: &str,
    owner: Option<&str>,
) -> PanelId {
    let mut br = BrowserPanelState::inert();
    br.owner = owner.map(str::to_owned);
    let pid = PanelId(id);
    let mut panel = Panel::from_content(pid, ws_id, PanelKind::Browser, PanelContent::Browser(Box::new(br)));
    panel.local_id = local_id.into();
    let _ = panel.rename(name);
    app.board.panels.push(panel);
    app.board.workspace_mut(ws_id).expect("ws").add_panel(pid);
    pid
}

fn set_browser_owner(app: &mut HorizonApp, br_id: PanelId, owner: Option<&str>) {
    app.board
        .panel_mut(br_id)
        .expect("browser")
        .browser_mut()
        .expect("browser state")
        .owner = owner.map(str::to_owned);
}

fn set_device_owner(app: &mut HorizonApp, dev_id: PanelId, owner: Option<&str>) {
    app.panel_render_caches.device_ui_state.entry(dev_id).or_default().owner = owner.map(str::to_owned);
}

fn published_owner(cat: &horizon_core::sync::SyncNodeCatalog, panel_id: &str) -> (String, u64) {
    let reg = cat
        .panels
        .iter()
        .find(|p| p.summary.panel_id == panel_id)
        .expect("published panel");
    (reg.summary.owner_panel_id.clone(), reg.summary.owner_updated_at_ms)
}

fn collect_shape_texts(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
    match shape {
        egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_owned()),
        egui::epaint::Shape::Vec(children) => {
            for child in children {
                collect_shape_texts(child, out);
            }
        }
        _ => {}
    }
}

fn render_overlay_texts_in(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) -> Vec<String> {
    let panel_rect = Rect::from_min_size(Pos2::new(20.0, 20.0), Vec2::new(620.0, 360.0));
    let head = crate::app::panel_chrome::PanelHead::for_rect(panel_rect, false);
    let output = ctx
        .run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let mirror_input = app.prepare_mirror_head_input(ui, panel_id, 1.0);
                let layout = crate::app::panel_chrome::HeadLayout::compute(
                    head,
                    crate::app::panel_chrome::HeadLayoutInput {
                        has_workspace_accent: false,
                        attention: horizon_core::Attention::Idle,
                        ssh_label_width: None,
                        session_id_width: None,
                        history_width: None,
                        text_size_full_width: None,
                        show_find: false,
                        show_cast: false,
                        row2_tabs_right: 0.0,
                        mirror: mirror_input,
                        static_widths: crate::app::panel_chrome::StaticLabelWidths::approx_default(),
                    },
                );
                app.paint_sync_panel_overlays(ui, panel_id, panel_rect, head, layout.mirror);
            });
        })
        .discard_textures();
    let mut texts = Vec::new();
    for clipped in &output.shapes {
        collect_shape_texts(&clipped.shape, &mut texts);
    }
    texts
}

fn render_overlay_texts(app: &mut HorizonApp, panel_id: PanelId) -> Vec<String> {
    let ctx = egui::Context::default();
    render_overlay_texts_in(&ctx, app, panel_id)
}

fn owned_panel(
    ids: (&str, &str, &str),
    name: &str,
    kind: SyncPanelKind,
    sort_order: u32,
    owner: &str,
    owner_ts: u64,
) -> SyncPanelSummary {
    let mut p = mk_panel(ids, name, kind, sort_order, ([40.0, 60.0], [640.0, 420.0]));
    p.owner_panel_id = owner.into();
    p.owner_updated_at_ms = owner_ts;
    p
}

fn multi_node_owner_summary() -> SyncBoardSummary {
    SyncBoardSummary {
        store_id: "store-own".into(),
        board_rev: 1,
        nodes: vec![mk_node("home-a", "Home A", true), mk_node("home-b", "Home B", true)],
        workspaces: vec![
            mk_ws("home-a", "ws-a", "Work A", 0, [0.0, 0.0], 0),
            mk_ws("home-b", "ws-b", "Work B", 0, [1_200.0, 0.0], 1),
        ],
        panels: vec![
            owned_panel(
                ("home-a", "ws-a", "p-agent-1"),
                "Claude",
                SyncPanelKind::Claude,
                0,
                "",
                0,
            ),
            owned_panel(("home-a", "ws-a", "p-agent-2"), "Codex", SyncPanelKind::Codex, 1, "", 0),
            owned_panel(
                ("home-a", "ws-a", "p-br-2"),
                "Docs",
                SyncPanelKind::Browser,
                3,
                "p-agent-1",
                1_700_000_100,
            ),
            owned_panel(
                ("home-a", "ws-a", "p-dev-1"),
                "Lab VNC",
                SyncPanelKind::Device,
                2,
                "p-agent-1",
                1_700_000_200,
            ),
            owned_panel(
                ("home-b", "ws-b", "p-agent-1"),
                "Other Claude",
                SyncPanelKind::Claude,
                0,
                "",
                0,
            ),
            owned_panel(
                ("home-b", "ws-b", "p-br-b"),
                "Remote B",
                SyncPanelKind::Browser,
                1,
                "p-agent-2",
                1_700_000_300,
            ),
        ],
        machines: Vec::new(),
        agent_models: Vec::new(),
    }
}

fn mirror_id(app: &HorizonApp, node: &str, panel_id: &str) -> PanelId {
    app.sync
        .panels
        .get(&(node.into(), panel_id.into()))
        .expect("mirror panel")
        .0
}

#[test]
fn home_catalog_publishes_browser_and_device_owner_links_and_handles_handoff() {
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace_at("Agents", [0.0, 0.0]);
    let _agent_a = add_local_panel_kind(&mut app, ws, 10, "agent-a", "Claude", PanelKind::Claude);
    let agent_b = add_local_panel_kind(&mut app, ws, 11, "agent-b", "Codex", PanelKind::Codex);
    let _shell = add_local_panel_kind(&mut app, ws, 12, "shell-s", "Shell", PanelKind::Shell);
    let br_id = add_local_browser(&mut app, ws, 13, "browser-1", "Preview", Some("horizon:agent-a"));
    let dev_id = add_local_device(&mut app, ws, 14, "device-1", "Lab VNC", ([40.0, 60.0], [640.0, 480.0]));
    set_device_owner(&mut app, dev_id, Some("horizon:agent-a"));

    let cat1 = app.next_sync_catalog().expect("initial catalog");
    let (br_owner_1, br_ts_1) = published_owner(&cat1, "browser-1");
    let (dev_owner_1, dev_ts_1) = published_owner(&cat1, "device-1");
    assert_eq!(br_owner_1, "agent-a");
    assert!(br_ts_1 > 0);
    assert_eq!(dev_owner_1, "agent-a");
    assert!(dev_ts_1 > 0);
    assert_eq!(published_owner(&cat1, "agent-a"), (String::new(), 0));
    assert!(app.next_sync_catalog().is_none(), "unchanged board must not republish");

    assert!(app.board.move_panel(agent_b, [300.0, 80.0]));
    let cat_move = app.next_sync_catalog().expect("republish after unrelated move");
    assert_eq!(published_owner(&cat_move, "browser-1"), ("agent-a".into(), br_ts_1));

    set_browser_owner(&mut app, br_id, Some("horizon:agent-b"));
    let cat_handoff = app.next_sync_catalog().expect("republish on handoff");
    let (br_owner_2, br_ts_2) = published_owner(&cat_handoff, "browser-1");
    assert_eq!(br_owner_2, "agent-b");
    assert!(br_ts_2 >= br_ts_1);

    set_device_owner(&mut app, dev_id, Some("horizon:panel:shell-s:nonce1234"));
    let cat_session = app.next_sync_catalog().expect("republish on session actor");
    let (dev_owner_2, dev_ts_2) = published_owner(&cat_session, "device-1");
    assert_eq!(dev_owner_2, "shell-s");
    assert!(dev_ts_2 >= dev_ts_1);
}

#[test]
fn home_catalog_clears_external_hidden_closed_and_transient_owners() {
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace_at("Agents", [0.0, 0.0]);
    let agent_a = add_local_panel_kind(&mut app, ws, 10, "agent-a", "Claude", PanelKind::Claude);
    let agent_b = add_local_panel_kind(&mut app, ws, 11, "agent-b", "Codex", PanelKind::Codex);
    let br_id = add_local_browser(&mut app, ws, 13, "browser-1", "Preview", Some("horizon:agent-b"));
    let dev_id = add_local_device(&mut app, ws, 14, "device-1", "Lab VNC", ([40.0, 60.0], [640.0, 480.0]));
    set_device_owner(&mut app, dev_id, Some("horizon:external:abcd1234"));

    let cat_ext = app.next_sync_catalog().expect("initial catalog");
    assert_eq!(published_owner(&cat_ext, "device-1"), (String::new(), 0));
    assert_eq!(published_owner(&cat_ext, "browser-1").0, "agent-b");

    app.board.set_panel_visible(agent_b, false);
    let cat_hidden = app.next_sync_catalog().expect("republish when owner hidden");
    assert_eq!(published_owner(&cat_hidden, "browser-1"), (String::new(), 0));

    app.board.set_panel_visible(agent_b, true);
    assert_eq!(
        published_owner(&app.next_sync_catalog().expect("visible again"), "browser-1").0,
        "agent-b"
    );
    app.board.close_panel(agent_b);
    let cat_closed = app.next_sync_catalog().expect("republish when owner closed");
    assert_eq!(published_owner(&cat_closed, "browser-1"), (String::new(), 0));

    set_browser_owner(&mut app, br_id, Some("horizon:agent-a"));
    assert_eq!(
        published_owner(&app.next_sync_catalog().expect("reacquire"), "browser-1").0,
        "agent-a"
    );
    set_browser_owner(&mut app, br_id, None);
    let cat_clear = app.next_sync_catalog().expect("republish on clear");
    assert_eq!(published_owner(&cat_clear, "browser-1"), (String::new(), 0));

    app.board.panel_mut(agent_a).expect("agent-a").transient = true;
    set_browser_owner(&mut app, br_id, Some("horizon:agent-a"));
    let cat_transient = app.next_sync_catalog().expect("republish when agent transient");
    assert_eq!(published_owner(&cat_transient, "browser-1"), (String::new(), 0));
}

#[test]
fn away_reconcile_isolates_nodes_and_tracks_handoff_unown_and_close() {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "away-own");
    let wake = app.output_wake.clone();
    let mut sum = multi_node_owner_summary();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));

    let a_agent1 = mirror_id(&app, "home-a", "p-agent-1");
    let a_agent2 = mirror_id(&app, "home-a", "p-agent-2");
    let a_br2 = mirror_id(&app, "home-a", "p-br-2");
    let a_dev1 = mirror_id(&app, "home-a", "p-dev-1");
    let b_agent1 = mirror_id(&app, "home-b", "p-agent-1");
    let b_br_b = mirror_id(&app, "home-b", "p-br-b");

    assert_eq!(app.sync.linked_owner_panel(a_br2), Some(a_agent1));
    assert_eq!(app.sync.linked_owner_panel(a_dev1), Some(a_agent1));
    assert_eq!(app.sync.linked_owner_panel(a_agent1), None);
    assert_eq!(app.sync.linked_owned_panels(a_agent1), vec![a_dev1, a_br2]);
    assert!(app.sync.linked_owned_panels(b_agent1).is_empty());
    assert_eq!(app.sync.linked_owner_panel(b_br_b), None);

    let br_remote = app.sync.remote_state(a_br2).expect("remote state");
    assert_eq!(br_remote.owner_panel_id.as_deref(), Some("p-agent-1"));
    assert_eq!(br_remote.owner_updated_at_ms, 1_700_000_100);

    sum.board_rev = 2;
    sum.panels[2].owner_panel_id = "p-agent-2".into();
    sum.panels[2].owner_updated_at_ms = 1_700_000_400;
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    assert_eq!(app.sync.linked_owner_panel(a_br2), Some(a_agent2));
    assert_eq!(app.sync.linked_owned_panels(a_agent1), vec![a_dev1]);
    assert_eq!(app.sync.linked_owned_panels(a_agent2), vec![a_br2]);

    sum.board_rev = 3;
    sum.panels[3].owner_panel_id.clear();
    sum.panels[3].owner_updated_at_ms = 0;
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    assert_eq!(app.sync.linked_owner_panel(a_dev1), None);
    assert!(app.sync.linked_owned_panels(a_agent1).is_empty());
    assert_eq!(app.sync.remote_state(a_dev1).expect("dev").owner_updated_at_ms, 0);

    app.board.close_panel(a_agent2);
    assert!(app.reap_closed_sync_mirrors());
    assert_eq!(app.sync.linked_owner_panel(a_br2), None);

    sum.board_rev = 4;
    sum.panels.clear();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    assert_eq!(app.sync.remote_owner_link_count, 0);
}

#[test]
fn away_linked_titlebar_pills_render_for_owned_and_owning_mirrors() {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "away-own-ui");
    let wake = app.output_wake.clone();
    let mut sum = multi_node_owner_summary();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));

    let a_agent1 = mirror_id(&app, "home-a", "p-agent-1");
    let a_agent2 = mirror_id(&app, "home-a", "p-agent-2");
    let a_br2 = mirror_id(&app, "home-a", "p-br-2");
    let b_agent1 = mirror_id(&app, "home-b", "p-agent-1");

    let br_texts = render_overlay_texts(&mut app, a_br2);
    assert!(
        br_texts.iter().any(|t| t == "Claude"),
        "expected owner link word on browser mirror, got {br_texts:?}"
    );
    let agent1_texts = render_overlay_texts(&mut app, a_agent1);
    assert!(
        agent1_texts.iter().any(|t| t == "2 linked"),
        "expected multi-link word on agent mirror, got {agent1_texts:?}"
    );
    let b_agent_texts = render_overlay_texts(&mut app, b_agent1);
    assert!(
        !b_agent_texts
            .iter()
            .any(|t| t == "Claude" || t == "Docs" || t.ends_with("linked")),
        "unlinked mirror should not paint linked text, got {b_agent_texts:?}"
    );

    sum.board_rev = 2;
    sum.panels[2].owner_panel_id = "p-agent-2".into();
    sum.panels[2].owner_updated_at_ms = 1_700_000_400;
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    let agent2_texts = render_overlay_texts(&mut app, a_agent2);
    assert!(
        agent2_texts.iter().any(|t| t == "Docs"),
        "expected single-link word on agent-2 mirror, got {agent2_texts:?}"
    );
}

#[test]
fn away_owner_links_cache_updates_on_create_rename_and_removal_and_reuses_galley() {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "away-own-cache");
    let wake = app.output_wake.clone();
    let mut sum = multi_node_owner_summary();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));

    let a_agent1 = mirror_id(&app, "home-a", "p-agent-1");
    let a_br2 = mirror_id(&app, "home-a", "p-br-2");
    let a_dev1 = mirror_id(&app, "home-a", "p-dev-1");
    assert!(!app.sync.owner_links_dirty);
    assert_eq!(
        app.sync.owner_links.get(&a_br2).map(|e| e.label.as_str()),
        Some("← Claude")
    );
    assert_eq!(
        app.sync.owner_links.get(&a_agent1).map(|e| e.label.as_str()),
        Some("→ 2 linked")
    );

    // Steady-state frames on the same context lay out the pill galley once and reuse the exact Arc<Galley>.
    let ctx = egui::Context::default();
    ctx.set_fonts(crate::app::bootstrap::configure_fonts());
    let _ = render_overlay_texts_in(&ctx, &mut app, a_br2);
    let galley_first = app
        .sync
        .owner_links
        .get(&a_br2)
        .and_then(|e| e.cached_galley.as_ref())
        .map(|(_, _, _, _, g)| std::sync::Arc::clone(g))
        .expect("cached galley after first render");
    let _ = render_overlay_texts_in(&ctx, &mut app, a_br2);
    let galley_second = app
        .sync
        .owner_links
        .get(&a_br2)
        .and_then(|e| e.cached_galley.as_ref())
        .map(|(_, _, _, _, g)| std::sync::Arc::clone(g))
        .expect("cached galley after second render");
    assert!(std::sync::Arc::ptr_eq(&galley_first, &galley_second));

    // Resetting the font atlas must invalidate the cached pill galley.
    ctx.set_fonts(egui::FontDefinitions::default());
    let _ = render_overlay_texts_in(&ctx, &mut app, a_br2);
    let galley_after_reset = app
        .sync
        .owner_links
        .get(&a_br2)
        .and_then(|e| e.cached_galley.as_ref())
        .map(|(_, _, _, _, g)| std::sync::Arc::clone(g))
        .expect("cached galley after font atlas reset");
    assert!(!std::sync::Arc::ptr_eq(&galley_second, &galley_after_reset));

    // Renaming the owning agent invalidates and updates the child's cached label/tooltip.
    sum.board_rev = 2;
    sum.panels[0].name = "Architect".into();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    assert_eq!(
        app.sync.owner_links.get(&a_br2).map(|e| e.label.as_str()),
        Some("← Architect")
    );
    assert_eq!(
        app.sync.owner_links.get(&a_br2).map(|e| e.tooltip.as_str()),
        Some("Driven by Architect — click to jump")
    );

    // Removing one child updates the owner entry from multi-link to single-link.
    sum.board_rev = 3;
    sum.panels
        .retain(|p| !(p.node_id == "home-a" && p.panel_id == "p-dev-1"));
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    assert!(!app.sync.owner_links.contains_key(&a_dev1));
    assert_eq!(
        app.sync.owner_links.get(&a_agent1).map(|e| e.label.as_str()),
        Some("→ Docs")
    );

    // Closing the owning agent clears both owner and child entries from the cache.
    app.board.close_panel(a_agent1);
    assert!(app.reap_closed_sync_mirrors());
    assert!(app.sync.owner_links.is_empty());
    assert!(!app.sync.owner_links_dirty);
}
