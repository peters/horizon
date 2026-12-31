use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubStore, build_bearer_ws_request, start_hub, unix_now_ms, ws_transport_config};
use horizon_sync_protocol::{
    AgentLane, AgentLaneMark, AgentLaneState, AgentLaneStep, AgentModelCatalog, AgentModelOption, AgentWhy,
    BoardSummary, DeviceRole, EnvelopePayload, Hello, NodePublish, PROTOCOL_VERSION, PanelKind, PanelSummary,
    PendingRestart, Pong, RetentionPolicy, SyncEnvelope, WorkspaceSummary, decode_and_sanitize_envelope,
    encode_envelope,
};
use prost::Message as _;
use rusqlite::{Connection, params};
use tungstenite::client::client_with_config;
use tungstenite::{Message, WebSocket};

fn fast_hub_config(db_path: std::path::PathBuf) -> HubConfig {
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), db_path);
    cfg.ping_interval = Duration::from_millis(250);
    cfg.silence_timeout = Duration::from_secs(5);
    cfg.hello_timeout = Duration::from_secs(5);
    cfg.flush_interval = Duration::from_millis(25);
    cfg.retention = RetentionPolicy::new(25, 16_384);
    cfg
}

fn send_payload(ws: &mut WebSocket<TcpStream>, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("ws send");
}

fn recv_until(
    ws: &mut WebSocket<TcpStream>,
    timeout: Duration,
    mut pred: impl FnMut(&EnvelopePayload) -> bool,
) -> Option<EnvelopePayload> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Binary(bytes)) => {
                let payload = decode_and_sanitize_envelope(&bytes).expect("valid envelope").payload?;
                if let EnvelopePayload::Ping(p) = &payload {
                    send_payload(
                        ws,
                        EnvelopePayload::Pong(Pong {
                            seq: p.seq,
                            sent_at_ms: p.sent_at_ms,
                            node_health: Vec::new(),
                        }),
                    );
                }
                if pred(&payload) {
                    return Some(payload);
                }
            }
            Ok(Message::Ping(_)) => {
                let _ = ws.flush();
            }
            Ok(Message::Close(_)) => return None,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return None,
        }
    }
    None
}

fn connect_peer(addr: SocketAddr, token: &str, id: &str, role: DeviceRole, node_id: &str) -> WebSocket<TcpStream> {
    let stream = TcpStream::connect(addr).expect("connect tcp");
    stream.set_nodelay(true).expect("nodelay");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("handshake read timeout");
    let req = build_bearer_ws_request(&format!("ws://{addr}/sync"), token).expect("bearer req");
    let (mut ws, _) = client_with_config(req, stream, Some(ws_transport_config())).expect("ws handshake");
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(40)))
        .expect("read timeout");
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: id.into(),
        display_name: id.into(),
        role: role as i32,
        node_id: node_id.into(),
        ..Default::default()
    };
    send_payload(&mut ws, EnvelopePayload::Hello(hello));
    assert!(
        recv_until(&mut ws, Duration::from_secs(2), |p| matches!(
            p,
            EnvelopePayload::Welcome(_)
        ))
        .is_some()
    );
    ws
}

fn recv_board_summary(ws: &mut WebSocket<TcpStream>, mut pred: impl FnMut(&BoardSummary) -> bool) -> BoardSummary {
    match recv_until(
        ws,
        Duration::from_secs(2),
        |p| matches!(p, EnvelopePayload::BoardSummary(b) if pred(b)),
    ) {
        Some(EnvelopePayload::BoardSummary(b)) => b,
        other => panic!("expected matching BoardSummary, got {other:?}"),
    }
}

fn mk_ws(id: &str, name: &str, sort_order: u32, pos: [f32; 2]) -> WorkspaceSummary {
    WorkspaceSummary {
        node_id: "rig-home".into(),
        workspace_id: id.into(),
        name: name.into(),
        position_x: pos[0],
        position_y: pos[1],
        sort_order,
        ..Default::default()
    }
}

fn mk_panel(id: &str, ws_id: &str, name: &str, sort_order: u32, pos: [f32; 2], size: [f32; 2]) -> PanelSummary {
    PanelSummary {
        node_id: "rig-home".into(),
        panel_id: id.into(),
        workspace_id: ws_id.into(),
        name: name.into(),
        kind: PanelKind::Command as i32,
        position_x: pos[0],
        position_y: pos[1],
        width: size[0],
        height: size[1],
        sort_order,
        ..Default::default()
    }
}

#[test]
fn hub_preserves_workspace_and_panel_sort_order_and_empty_workspaces() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub.sqlite"))).expect("start hub");
    let (tok_node, tok_view) = hub
        .with_store(|s| {
            let now = unix_now_ms();
            Ok::<_, horizon_hub::HubError>((
                s.issue_device("dev-home", "Home", DeviceRole::Full, "rig-home", now)?
                    .bearer_token,
                s.issue_device("dev-away", "Away", DeviceRole::Full, "", now)?
                    .bearer_token,
            ))
        })
        .expect("issue");

    let mut ws_node = connect_peer(hub.local_addr(), &tok_node, "dev-home", DeviceRole::Full, "rig-home");
    let mut ws_view = connect_peer(hub.local_addr(), &tok_view, "dev-away", DeviceRole::Full, "");

    // Non-alphabetical workspace order (Zeta, Alpha, Mike) + empty workspace + non-alphabetical panel IDs.
    let publish1 = NodePublish {
        node_id: "rig-home".into(),
        catalog_rev: 1,
        workspaces: vec![
            mk_ws("ws-z", "Zeta", 0, [0.0, 0.0]),
            mk_ws("ws-a", "Alpha", 1, [0.0, 800.0]),
            mk_ws("ws-m", "Mike", 2, [1_500.0, 0.0]),
            mk_ws("ws-empty", "Empty", 3, [2_500.0, 0.0]),
        ],
        panels: vec![
            mk_panel("p-zeta-2", "ws-z", "colors", 0, [20.0, 60.0], [900.0, 420.0]),
            mk_panel("p-zeta-1", "ws-z", "scroll", 1, [940.0, 60.0], [420.0, 600.0]),
            mk_panel("p-alpha-b", "ws-a", "bash-input", 0, [20.0, 860.0], [700.0, 360.0]),
            mk_panel("p-alpha-a", "ws-a", "pager", 1, [740.0, 860.0], [600.0, 360.0]),
        ],
        machines: Vec::new(),
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
        desktops: Vec::new(),
        ..Default::default()
    };
    send_payload(&mut ws_node, EnvelopePayload::NodePublish(publish1));

    let sum1 = recv_board_summary(&mut ws_view, |b| b.workspaces.len() == 4 && b.panels.len() == 4);
    let ws_names: Vec<&str> = sum1.workspaces.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(ws_names, vec!["Zeta", "Alpha", "Mike", "Empty"]);
    let zeta_panels: Vec<&str> = sum1
        .panels
        .iter()
        .filter(|p| p.workspace_id == "ws-z")
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(zeta_panels, vec!["colors", "scroll"]);
    let alpha_panels: Vec<&str> = sum1
        .panels
        .iter()
        .filter(|p| p.workspace_id == "ws-a")
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(alpha_panels, vec!["bash-input", "pager"]);

    // Reorder workspaces and panels, and close a panel while keeping its workspace.
    let publish2 = NodePublish {
        node_id: "rig-home".into(),
        catalog_rev: 2,
        workspaces: vec![
            mk_ws("ws-m", "Mike", 0, [1_500.0, 0.0]),
            mk_ws("ws-z", "Zeta", 1, [0.0, 0.0]),
            mk_ws("ws-a", "Alpha", 2, [0.0, 800.0]),
        ],
        panels: vec![
            mk_panel("p-zeta-1", "ws-z", "scroll", 0, [20.0, 60.0], [420.0, 600.0]),
            mk_panel("p-zeta-2", "ws-z", "colors", 1, [460.0, 60.0], [900.0, 420.0]),
        ],
        machines: Vec::new(),
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
        desktops: Vec::new(),
        ..Default::default()
    };
    send_payload(&mut ws_node, EnvelopePayload::NodePublish(publish2));

    let sum2 = recv_board_summary(&mut ws_view, |b| b.workspaces.len() == 3 && b.panels.len() == 2);
    let ws_names2: Vec<&str> = sum2.workspaces.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(ws_names2, vec!["Mike", "Zeta", "Alpha"]);
    let zeta_panels2: Vec<&str> = sum2.panels.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(zeta_panels2, vec!["scroll", "colors"]);
}

#[test]
fn hub_migrates_legacy_sqlite_schema_without_sort_order_idempotently() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("legacy-hub.sqlite");

    // Seed a pre-migration database whose workspaces and panels tables lack sort_order.
    {
        let conn = Connection::open(&db_path).expect("open raw sqlite");
        conn.execute_batch(
            "CREATE TABLE hub_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE devices (device_id TEXT PRIMARY KEY, display_name TEXT NOT NULL, role INTEGER NOT NULL, token_sha256 BLOB NOT NULL, node_id TEXT NOT NULL, created_at_ms INTEGER NOT NULL, revoked_at_ms INTEGER);
             CREATE TABLE pairing_codes (code_id TEXT PRIMARY KEY, code_sha256 BLOB NOT NULL, role INTEGER NOT NULL, node_id TEXT NOT NULL, created_at_ms INTEGER NOT NULL, expires_at_ms INTEGER NOT NULL, redeemed_at_ms INTEGER, redeemed_device_id TEXT);
             CREATE TABLE nodes (node_id TEXT PRIMARY KEY, owner_device_id TEXT NOT NULL, display_name TEXT NOT NULL, color_idx INTEGER NOT NULL, online INTEGER NOT NULL, last_seen_ms INTEGER NOT NULL, catalog_rev INTEGER NOT NULL);
             CREATE TABLE workspaces (node_id TEXT NOT NULL, workspace_id TEXT NOT NULL, proto BLOB NOT NULL, PRIMARY KEY (node_id, workspace_id));
             CREATE TABLE panels (node_id TEXT NOT NULL, panel_id TEXT NOT NULL, workspace_id TEXT NOT NULL, proto BLOB NOT NULL, PRIMARY KEY (node_id, panel_id));
             INSERT INTO hub_meta VALUES ('store_id', 'store-legacy'), ('board_rev', '5');
             INSERT INTO nodes VALUES ('rig-home', 'dev-home', 'Home', 0, 1, 1000, 1);",
        )
        .expect("seed legacy schema");
        let legacy_ws = mk_ws("ws-legacy", "Legacy", 0, [10.0, 20.0]);
        let legacy_panel = mk_panel("p-legacy", "ws-legacy", "shell", 0, [15.0, 40.0], [500.0, 300.0]);
        conn.execute(
            "INSERT INTO workspaces (node_id, workspace_id, proto) VALUES (?1, ?2, ?3)",
            params!["rig-home", "ws-legacy", legacy_ws.encode_to_vec()],
        )
        .expect("insert legacy ws");
        conn.execute(
            "INSERT INTO panels (node_id, panel_id, workspace_id, proto) VALUES (?1, ?2, ?3, ?4)",
            params!["rig-home", "p-legacy", "ws-legacy", legacy_panel.encode_to_vec()],
        )
        .expect("insert legacy panel");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o600)).expect("chmod 0600");
    }

    // Opening twice proves migration is idempotent and preserves legacy rows.
    let store1 = HubStore::open(&db_path).expect("open migrated store first time");
    let sum1 = store1.board_summary().expect("board summary after migration");
    assert_eq!(sum1.store_id, "store-legacy");
    assert_eq!(sum1.workspaces.len(), 1);
    assert_eq!(sum1.workspaces[0].name, "Legacy");
    assert_eq!(sum1.panels.len(), 1);
    assert_eq!(sum1.panels[0].name, "shell");
    drop(store1);

    let store2 = HubStore::open(&db_path).expect("open migrated store second time");
    let sum2 = store2.board_summary().expect("board summary second open");
    assert_eq!(sum2.workspaces.len(), 1);
    assert_eq!(sum2.panels.len(), 1);
}

#[test]
fn hub_relays_agent_model_catalogs_and_replaces_them_on_the_next_publish() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub.sqlite"))).expect("start hub");
    let (tok_node, tok_view) = hub
        .with_store(|s| {
            let now = unix_now_ms();
            Ok::<_, horizon_hub::HubError>((
                s.issue_device("dev-home", "Home", DeviceRole::Full, "rig-home", now)?
                    .bearer_token,
                s.issue_device("dev-away", "Away", DeviceRole::Full, "", now)?
                    .bearer_token,
            ))
        })
        .expect("issue");
    let mut ws_node = connect_peer(hub.local_addr(), &tok_node, "dev-home", DeviceRole::Full, "rig-home");
    let mut ws_view = connect_peer(hub.local_addr(), &tok_view, "dev-away", DeviceRole::Full, "");
    let catalog = |kind: PanelKind, ids: &[&str]| AgentModelCatalog {
        node_id: "rig-home".into(),
        kind: kind as i32,
        models: ids
            .iter()
            .map(|id| AgentModelOption {
                id: (*id).into(),
                label: (*id).into(),
                efforts: vec!["low".into(), "high".into()],
                default_effort: "high".into(),
                ..AgentModelOption::default()
            })
            .collect(),
        fetched_at_ms: 7,
    };

    send_payload(
        &mut ws_node,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "rig-home".into(),
            catalog_rev: 1,
            agent_models: vec![
                catalog(PanelKind::Codex, &["gpt-6.2-sol"]),
                catalog(PanelKind::Claude, &["opus", "sonnet"]),
            ],
            ..NodePublish::default()
        }),
    );
    let first = recv_board_summary(&mut ws_view, |b| b.agent_models.len() == 2);
    let kinds: Vec<i32> = first.agent_models.iter().map(|c| c.kind).collect();
    assert_eq!(kinds, vec![PanelKind::Codex as i32, PanelKind::Claude as i32]);
    assert_eq!(first.agent_models[1].models.len(), 2);
    assert_eq!(first.agent_models[1].models[0].default_effort, "high");

    send_payload(
        &mut ws_node,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "rig-home".into(),
            catalog_rev: 2,
            agent_models: vec![catalog(PanelKind::Agy, &["gemini-4-neon"])],
            ..NodePublish::default()
        }),
    );
    let second = recv_board_summary(&mut ws_view, |b| {
        b.agent_models.len() == 1 && b.agent_models[0].kind == PanelKind::Agy as i32
    });
    assert_eq!(second.agent_models[0].models[0].id, "gemini-4-neon");
}

#[test]
fn hub_relays_panel_summary_brief_fields() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub.sqlite"))).expect("start hub");
    let (tok_node, tok_view) = hub
        .with_store(|s| {
            let now = unix_now_ms();
            Ok::<_, horizon_hub::HubError>((
                s.issue_device("dev-home", "Home", DeviceRole::Full, "rig-home", now)?
                    .bearer_token,
                s.issue_device("dev-away", "Away", DeviceRole::ViewAndApprove, "", now)?
                    .bearer_token,
            ))
        })
        .expect("issue");
    let mut ws_node = connect_peer(hub.local_addr(), &tok_node, "dev-home", DeviceRole::Full, "rig-home");
    let mut ws_view = connect_peer(hub.local_addr(), &tok_view, "dev-away", DeviceRole::ViewAndApprove, "");

    let mut panel = mk_panel("p-claude", "ws-1", "Claude", 0, [0.0, 0.0], [640.0, 400.0]);
    panel.kind = PanelKind::Claude as i32;
    panel.brief_goal = "Add agent brief to Sync".into();
    panel.brief_now = "Edit catalog.rs".into();
    panel.brief_result = String::new();

    send_payload(
        &mut ws_node,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "rig-home".into(),
            catalog_rev: 1,
            workspaces: vec![mk_ws("ws-1", "Work", 0, [0.0, 0.0])],
            panels: vec![panel],
            ..NodePublish::default()
        }),
    );

    let board = recv_board_summary(&mut ws_view, |b| {
        b.panels
            .iter()
            .any(|p| p.panel_id == "p-claude" && !p.brief_goal.is_empty())
    });
    let relayed = board
        .panels
        .iter()
        .find(|p| p.panel_id == "p-claude")
        .expect("relayed panel");
    assert_eq!(relayed.brief_goal, "Add agent brief to Sync");
    assert_eq!(relayed.brief_now, "Edit catalog.rs");
    assert_eq!(relayed.brief_result, "");
}

#[test]
fn hub_relays_panel_summary_agent_why() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub.sqlite"))).expect("start hub");
    let (tok_node, tok_view) = hub
        .with_store(|s| {
            let now = unix_now_ms();
            Ok::<_, horizon_hub::HubError>((
                s.issue_device("dev-home", "Home", DeviceRole::Full, "rig-home", now)?
                    .bearer_token,
                s.issue_device("dev-away", "Away", DeviceRole::ViewAndApprove, "", now)?
                    .bearer_token,
            ))
        })
        .expect("issue");
    let mut ws_node = connect_peer(hub.local_addr(), &tok_node, "dev-home", DeviceRole::Full, "rig-home");
    let mut ws_view = connect_peer(hub.local_addr(), &tok_view, "dev-away", DeviceRole::ViewAndApprove, "");

    let mut panel = mk_panel("p-codex", "ws-1", "Codex", 0, [0.0, 0.0], [640.0, 400.0]);
    panel.kind = PanelKind::Codex as i32;
    panel.agent_why = Some(AgentWhy {
        first_ask: String::new(),
        newest_ask: "Show why each agent runs".into(),
        ask_count: 1,
        lane: Some(AgentLane {
            slug: "why-sync".into(),
            state: AgentLaneState::NeedsYou as i32,
            title: "Agent why".into(),
            steps: vec![AgentLaneStep {
                text: "Wire field".into(),
                mark: AgentLaneMark::Working as i32,
                note: String::new(),
            }],
            next: String::new(),
            waits: "your yes".into(),
            stale: false,
        }),
        question: Some(horizon_sync_protocol::AgentQuestion {
            id: "0123456789abcdef".into(),
            text: "Should I merge #218?".into(),
        }),
    });
    let expected = panel.agent_why.clone();

    send_payload(
        &mut ws_node,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "rig-home".into(),
            catalog_rev: 1,
            workspaces: vec![mk_ws("ws-1", "Work", 0, [0.0, 0.0])],
            panels: vec![panel],
            ..NodePublish::default()
        }),
    );

    let board = recv_board_summary(&mut ws_view, |b| {
        b.panels
            .iter()
            .any(|p| p.panel_id == "p-codex" && p.agent_why.is_some())
    });
    let relayed = board
        .panels
        .iter()
        .find(|p| p.panel_id == "p-codex")
        .expect("relayed panel");
    assert_eq!(relayed.agent_why, expected);
}

#[test]
fn hub_relays_panel_summary_prompt_detail_fields() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub.sqlite"))).expect("start hub");
    let (tok_node, tok_view) = hub
        .with_store(|s| {
            let now = unix_now_ms();
            Ok::<_, horizon_hub::HubError>((
                s.issue_device("dev-home", "Home", DeviceRole::Full, "rig-home", now)?
                    .bearer_token,
                s.issue_device("dev-away", "Away", DeviceRole::ViewAndApprove, "", now)?
                    .bearer_token,
            ))
        })
        .expect("issue");
    let mut ws_node = connect_peer(hub.local_addr(), &tok_node, "dev-home", DeviceRole::Full, "rig-home");
    let mut ws_view = connect_peer(hub.local_addr(), &tok_view, "dev-away", DeviceRole::ViewAndApprove, "");

    let mut panel = mk_panel("p-claude", "ws-1", "Claude", 0, [0.0, 0.0], [640.0, 400.0]);
    panel.kind = PanelKind::Claude as i32;
    panel.active_prompt_id = "prompt:p-claude:1".into();
    panel.active_prompt_label = "Approve agent action?".into();
    panel.prompt_detail = "cargo test -p horizon-core".into();
    panel.prompt_tool = "Bash".into();
    panel.prompt_harmless = true;

    send_payload(
        &mut ws_node,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "rig-home".into(),
            catalog_rev: 1,
            workspaces: vec![mk_ws("ws-1", "Work", 0, [0.0, 0.0])],
            panels: vec![panel.clone()],
            ..NodePublish::default()
        }),
    );

    let board = recv_board_summary(&mut ws_view, |b| {
        b.panels
            .iter()
            .any(|p| p.panel_id == "p-claude" && !p.prompt_detail.is_empty())
    });
    let relayed = board
        .panels
        .iter()
        .find(|p| p.panel_id == "p-claude")
        .expect("relayed panel");
    assert_eq!(relayed.prompt_detail, "cargo test -p horizon-core");
    assert_eq!(relayed.prompt_tool, "Bash");
    assert!(relayed.prompt_harmless);

    // Hub relays a 10-line question with 9 numbered options without truncating at 4 lines.
    let question_menu = "Pick target\n1. A\n2. B\n3. C\n4. D\n5. E\n6. F\n7. G\n8. H\n9. I";
    panel.active_prompt_id = "prompt:p-claude:2".into();
    panel.active_prompt_label = "Agent asks a question".into();
    panel.prompt_detail = question_menu.into();
    panel.prompt_tool = "AskUserQuestion".into();
    panel.prompt_harmless = false;
    send_payload(
        &mut ws_node,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "rig-home".into(),
            catalog_rev: 2,
            workspaces: vec![mk_ws("ws-1", "Work", 0, [0.0, 0.0])],
            panels: vec![panel.clone()],
            ..NodePublish::default()
        }),
    );

    let question_board = recv_board_summary(&mut ws_view, |b| {
        b.panels
            .iter()
            .any(|p| p.panel_id == "p-claude" && p.active_prompt_id == "prompt:p-claude:2")
    });
    let relayed_q = question_board
        .panels
        .iter()
        .find(|p| p.panel_id == "p-claude")
        .expect("relayed question panel");
    assert_eq!(relayed_q.prompt_detail, question_menu);
    assert_eq!(relayed_q.prompt_tool, "AskUserQuestion");
    assert!(!relayed_q.prompt_harmless);

    // Clearing active_prompt_id on the next publish clears the relayed prompt detail fields.
    panel.active_prompt_id.clear();
    panel.active_prompt_label.clear();
    send_payload(
        &mut ws_node,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "rig-home".into(),
            catalog_rev: 3,
            workspaces: vec![mk_ws("ws-1", "Work", 0, [0.0, 0.0])],
            panels: vec![panel],
            ..NodePublish::default()
        }),
    );

    let cleared_board = recv_board_summary(&mut ws_view, |b| {
        b.panels
            .iter()
            .any(|p| p.panel_id == "p-claude" && p.active_prompt_id.is_empty())
    });
    let cleared = cleared_board
        .panels
        .iter()
        .find(|p| p.panel_id == "p-claude")
        .expect("cleared panel");
    assert_eq!(cleared.prompt_detail, "");
    assert_eq!(cleared.prompt_tool, "");
    assert!(!cleared.prompt_harmless);
}

#[test]
fn hub_relays_the_pending_restart_of_a_node_and_clears_it_on_a_new_session_or_publish() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub.sqlite"))).expect("start hub");
    let (tok_node, tok_view) = hub
        .with_store(|s| {
            let now = unix_now_ms();
            Ok::<_, horizon_hub::HubError>((
                s.issue_device("dev-home", "Home", DeviceRole::Full, "rig-home", now)?
                    .bearer_token,
                s.issue_device("dev-away", "Away", DeviceRole::Full, "", now)?
                    .bearer_token,
            ))
        })
        .expect("issue");
    let mut ws_node = connect_peer(hub.local_addr(), &tok_node, "dev-home", DeviceRole::Full, "rig-home");
    let mut ws_view = connect_peer(hub.local_addr(), &tok_view, "dev-away", DeviceRole::Full, "");
    let restart_of = |summary: &BoardSummary| {
        summary
            .nodes
            .iter()
            .find(|node| node.node_id == "rig-home")
            .and_then(|node| node.pending_restart.clone())
    };

    send_payload(
        &mut ws_node,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "rig-home".into(),
            catalog_rev: 1,
            pending_restart: Some(PendingRestart {
                deadline_ms: 1_900_000_000_000,
                reason: format!("deploy\u{1b}[31m {}", "x".repeat(300)),
            }),
            ..NodePublish::default()
        }),
    );
    let first = recv_board_summary(&mut ws_view, |b| restart_of(b).is_some());
    let restart = restart_of(&first).expect("pending restart");
    assert_eq!(restart.deadline_ms, 1_900_000_000_000);
    assert!(restart.reason.starts_with("deploy"));
    assert!(!restart.reason.contains('\u{1b}'), "the reason is one plain line");
    assert!(restart.reason.chars().count() <= 200);

    // A node that registers again starts without the restart of its earlier session.
    drop(ws_node);
    let mut ws_node = connect_peer(hub.local_addr(), &tok_node, "dev-home", DeviceRole::Full, "rig-home");
    recv_board_summary(&mut ws_view, |b| {
        b.nodes.iter().any(|node| node.node_id == "rig-home" && node.online) && restart_of(b).is_none()
    });

    send_payload(
        &mut ws_node,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "rig-home".into(),
            catalog_rev: 2,
            ..NodePublish::default()
        }),
    );
    let second = recv_board_summary(&mut ws_view, |b| {
        b.nodes.iter().any(|node| node.node_id == "rig-home") && restart_of(b).is_none()
    });
    assert!(restart_of(&second).is_none(), "a publish without a restart clears it");
}

#[test]
fn hub_relays_panel_last_activity_and_clamps_future_values() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub.sqlite"))).expect("start hub");
    let now = unix_now_ms();
    let (tok_node, tok_laptop, tok_desktop) = hub
        .with_store(|s| {
            Ok::<_, horizon_hub::HubError>((
                s.issue_device("dev-home", "Home", DeviceRole::Full, "rig-home", now)?
                    .bearer_token,
                s.issue_device("dev-laptop", "Laptop", DeviceRole::Full, "", now)?
                    .bearer_token,
                s.issue_device("dev-desktop", "Desktop", DeviceRole::Full, "", now)?
                    .bearer_token,
            ))
        })
        .expect("issue");
    let mut ws_node = connect_peer(hub.local_addr(), &tok_node, "dev-home", DeviceRole::Full, "rig-home");
    let mut ws_laptop = connect_peer(hub.local_addr(), &tok_laptop, "dev-laptop", DeviceRole::Full, "");
    let mut ws_desktop = connect_peer(hub.local_addr(), &tok_desktop, "dev-desktop", DeviceRole::Full, "");

    let active = now.saturating_sub(180_000);
    let panel_at = |panel_id: &str, last_activity_at_ms| {
        let mut panel = mk_panel(panel_id, "ws-1", "Shell", 0, [0.0, 0.0], [640.0, 400.0]);
        panel.last_activity_at_ms = last_activity_at_ms;
        panel
    };
    send_payload(
        &mut ws_node,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "rig-home".into(),
            catalog_rev: 1,
            workspaces: vec![mk_ws("ws-1", "Work", 0, [0.0, 0.0])],
            panels: vec![
                panel_at("p-active", active),
                panel_at("p-future", now.saturating_add(3_600_000)),
                panel_at("p-unknown", 0),
            ],
            ..NodePublish::default()
        }),
    );

    // Each away device gets the same home-side times.
    for ws_away in [&mut ws_laptop, &mut ws_desktop] {
        let board = recv_board_summary(ws_away, |b| b.panels.len() == 3);
        let time_of = |panel_id: &str| {
            board
                .panels
                .iter()
                .find(|p| p.panel_id == panel_id)
                .unwrap_or_else(|| panic!("missing {panel_id}"))
                .last_activity_at_ms
        };
        assert_eq!(time_of("p-active"), active);
        assert_eq!(time_of("p-future"), 0);
        assert_eq!(time_of("p-unknown"), 0);
    }
}

#[test]
fn hub_relays_panel_agent_update_wait_and_maps_unknown_to_none() {
    use horizon_sync_protocol::AgentUpdateWait;

    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub.sqlite"))).expect("start hub");
    let now = unix_now_ms();
    let (tok_node, tok_view) = hub
        .with_store(|s| {
            Ok::<_, horizon_hub::HubError>((
                s.issue_device("dev-home", "Home", DeviceRole::Full, "rig-home", now)?
                    .bearer_token,
                s.issue_device("dev-away", "Away", DeviceRole::ViewAndApprove, "", now)?
                    .bearer_token,
            ))
        })
        .expect("issue");
    let mut ws_node = connect_peer(hub.local_addr(), &tok_node, "dev-home", DeviceRole::Full, "rig-home");
    let mut ws_view = connect_peer(hub.local_addr(), &tok_view, "dev-away", DeviceRole::ViewAndApprove, "");

    let panel_with = |panel_id: &str, agent_update_wait: i32| {
        let mut panel = mk_panel(panel_id, "ws-1", "Claude", 0, [0.0, 0.0], [640.0, 400.0]);
        panel.kind = PanelKind::Claude as i32;
        panel.agent_update_wait = agent_update_wait;
        panel
    };
    send_payload(
        &mut ws_node,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "rig-home".into(),
            catalog_rev: 1,
            workspaces: vec![mk_ws("ws-1", "Work", 0, [0.0, 0.0])],
            panels: vec![
                panel_with("p-working", AgentUpdateWait::Working as i32),
                panel_with("p-bg", AgentUpdateWait::BackgroundWork as i32),
                panel_with("p-unknown", 42),
                panel_with("p-none", AgentUpdateWait::None as i32),
            ],
            ..NodePublish::default()
        }),
    );

    let board = recv_board_summary(&mut ws_view, |b| b.panels.len() == 4);
    let wait_of = |panel_id: &str| {
        board
            .panels
            .iter()
            .find(|p| p.panel_id == panel_id)
            .unwrap_or_else(|| panic!("missing {panel_id}"))
            .agent_update_wait
    };
    assert_eq!(wait_of("p-working"), AgentUpdateWait::Working as i32);
    assert_eq!(wait_of("p-bg"), AgentUpdateWait::BackgroundWork as i32);
    assert_eq!(wait_of("p-unknown"), AgentUpdateWait::None as i32);
    assert_eq!(wait_of("p-none"), AgentUpdateWait::None as i32);
}
