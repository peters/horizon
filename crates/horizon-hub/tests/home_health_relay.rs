use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubStore, build_bearer_ws_request, start_hub, unix_now_ms, ws_transport_config};
use horizon_sync_protocol::{
    BoardSummary, DesktopReach, DesktopTarget, DeviceRole, EnvelopePayload, Hello, HomeHealth, NodeHealth, NodePublish,
    PROTOCOL_VERSION, Ping, Pong, RetentionPolicy, SyncEnvelope, WorkspaceSummary, decode_and_sanitize_envelope,
    encode_envelope,
};
use tungstenite::client::client_with_config;
use tungstenite::{Message, WebSocket};

fn fast_hub_config(db_path: PathBuf) -> HubConfig {
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), db_path);
    cfg.ping_interval = Duration::from_secs(2);
    cfg.silence_timeout = Duration::from_secs(10);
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
        .set_read_timeout(Some(Duration::from_secs(5)))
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

fn recv_board(ws: &mut WebSocket<TcpStream>, mut pred: impl FnMut(&BoardSummary) -> bool) -> BoardSummary {
    match recv_until(
        ws,
        Duration::from_secs(2),
        |p| matches!(p, EnvelopePayload::BoardSummary(b) if pred(b)),
    ) {
        Some(EnvelopePayload::BoardSummary(b)) => b,
        other => panic!("expected matching BoardSummary, got {other:?}"),
    }
}

fn recv_pong(ws: &mut WebSocket<TcpStream>, seq: u64) -> Pong {
    match recv_until(
        ws,
        Duration::from_secs(2),
        |p| matches!(p, EnvelopePayload::Pong(pg) if pg.seq == seq),
    ) {
        Some(EnvelopePayload::Pong(pg)) => pg,
        other => panic!("expected Pong seq={seq}, got {other:?}"),
    }
}

fn mk_health(cpu_percent: u32, uptime_secs: u64) -> HomeHealth {
    HomeHealth {
        cpu_percent,
        cpu_cores: 8,
        load_avg_1m_x100: 120,
        memory_used_bytes: 8 * 1_024 * 1_024 * 1_024,
        memory_total_bytes: 32 * 1_024 * 1_024 * 1_024,
        disk_avail_bytes: 90 * 1_024 * 1_024 * 1_024,
        disk_total_bytes: 256 * 1_024 * 1_024 * 1_024,
        uptime_secs,
        sampled_at_ms: 1_700_000_000_000,
    }
}

#[test]
fn hub_relays_home_health_in_ram_only_blocks_away_spoofing_and_clears_on_disconnect() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("hub.sqlite");
    let hub = start_hub(&fast_hub_config(db_path.clone())).expect("start hub");
    let now = unix_now_ms();
    let (tok_bravo, tok_alpha, tok_full, tok_view) = hub.with_store(|s| {
        (
            s.issue_device("dev-home-b", "Home B", DeviceRole::Full, "node-b", now)
                .expect("issue node-b")
                .bearer_token,
            s.issue_device("dev-home-a", "Home A", DeviceRole::Full, "node-a", now)
                .expect("issue node-a")
                .bearer_token,
            s.issue_device("dev-full", "Away Full", DeviceRole::Full, "", now)
                .expect("issue full")
                .bearer_token,
            s.issue_device("dev-view", "Away View", DeviceRole::ViewAndApprove, "", now)
                .expect("issue view")
                .bearer_token,
        )
    });

    let mut ws_bravo = connect_peer(hub.local_addr(), &tok_bravo, "dev-home-b", DeviceRole::Full, "node-b");
    let mut ws_alpha = connect_peer(hub.local_addr(), &tok_alpha, "dev-home-a", DeviceRole::Full, "node-a");

    let alpha_initial = mk_health(22, 1_000);
    let bravo_initial = mk_health(64, 2_000);
    send_payload(
        &mut ws_bravo,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "node-b".into(),
            catalog_rev: 1,
            health: Some(bravo_initial),
            ..Default::default()
        }),
    );
    send_payload(
        &mut ws_alpha,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "node-a".into(),
            catalog_rev: 1,
            workspaces: vec![WorkspaceSummary {
                node_id: "node-a".into(),
                workspace_id: "ws-1".into(),
                name: "Main".into(),
                ..Default::default()
            }],
            health: Some(alpha_initial),
            ..Default::default()
        }),
    );

    // Newly connecting Full and ViewAndApprove subscribers both receive health on initial BoardSummary.
    let mut ws_full = connect_peer(hub.local_addr(), &tok_full, "dev-full", DeviceRole::Full, "");
    let mut ws_view = connect_peer(hub.local_addr(), &tok_view, "dev-view", DeviceRole::ViewAndApprove, "");

    for ws in [&mut ws_full, &mut ws_view] {
        let board = recv_board(ws, |b| {
            b.nodes
                .iter()
                .any(|n| n.node_id == "node-a" && n.health == Some(alpha_initial))
                && b.nodes
                    .iter()
                    .any(|n| n.node_id == "node-b" && n.health == Some(bravo_initial))
        });
        assert_eq!(board.nodes.len(), 2);
    }

    // Raw SQLite store holds zero health telemetry.
    let raw_store_board = hub.with_store(|s| s.board_summary()).expect("raw store board");
    assert!(
        raw_store_board.nodes.iter().all(|n| n.health.is_none()),
        "SQLite store must never persist HomeHealth"
    );
    let board_rev_before_ping = raw_store_board.board_rev;

    // Node Ping.node_health updates RAM-only health without bumping board_rev or writing health to SQLite.
    let alpha_updated = mk_health(88, 1_010);
    send_payload(
        &mut ws_alpha,
        EnvelopePayload::Ping(Ping {
            seq: 41,
            sent_at_ms: now,
            node_health: Some(alpha_updated),
        }),
    );
    let node_pong = recv_pong(&mut ws_alpha, 41);
    assert!(
        node_pong.node_health.is_empty(),
        "node Pong must not echo node_health entries"
    );

    assert_spoof_rejected_and_sqlite_clean(
        &hub,
        &db_path,
        now,
        board_rev_before_ping,
        &mut ws_full,
        &mut ws_view,
        alpha_updated,
        bravo_initial,
    );
    assert_refresh_and_disconnect_clear(
        &mut ws_alpha,
        &mut ws_bravo,
        &mut ws_full,
        now,
        alpha_updated,
        bravo_initial,
    );
}

#[allow(clippy::too_many_arguments)]
fn assert_spoof_rejected_and_sqlite_clean(
    hub: &horizon_hub::HubHandle,
    db_path: &std::path::Path,
    now: u64,
    board_rev_before_ping: u64,
    ws_full: &mut WebSocket<TcpStream>,
    ws_view: &mut WebSocket<TcpStream>,
    alpha_updated: HomeHealth,
    bravo_initial: HomeHealth,
) {
    let spoof = mk_health(1, 999_999);
    send_payload(
        ws_full,
        EnvelopePayload::Ping(Ping {
            seq: 51,
            sent_at_ms: now,
            node_health: Some(spoof),
        }),
    );
    let full_pong = recv_pong(ws_full, 51);
    assert_eq!(
        full_pong.node_health,
        vec![
            NodeHealth {
                node_id: "node-a".into(),
                health: Some(alpha_updated),
            },
            NodeHealth {
                node_id: "node-b".into(),
                health: Some(bravo_initial),
            },
        ]
    );

    send_payload(
        ws_view,
        EnvelopePayload::Ping(Ping {
            seq: 52,
            sent_at_ms: now,
            node_health: Some(spoof),
        }),
    );
    let view_pong = recv_pong(ws_view, 52);
    assert_eq!(view_pong.node_health, full_pong.node_health);

    let after_ping_store = hub.with_store(|s| s.board_summary()).expect("raw store after ping");
    assert_eq!(after_ping_store.board_rev, board_rev_before_ping);
    assert!(after_ping_store.nodes.iter().all(|n| n.health.is_none()));
    let reopened = HubStore::open(db_path).expect("reopen HubStore");
    assert!(
        reopened
            .board_summary()
            .expect("reopened summary")
            .nodes
            .iter()
            .all(|n| n.health.is_none())
    );
}

fn assert_refresh_and_disconnect_clear(
    ws_alpha: &mut WebSocket<TcpStream>,
    ws_bravo: &mut WebSocket<TcpStream>,
    ws_full: &mut WebSocket<TcpStream>,
    now: u64,
    alpha_updated: HomeHealth,
    bravo_initial: HomeHealth,
) {
    // Subsequent BoardSummary carries node-a's Ping-updated health.
    send_payload(
        ws_bravo,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "node-b".into(),
            catalog_rev: 2,
            workspaces: vec![WorkspaceSummary {
                node_id: "node-b".into(),
                workspace_id: "ws-b".into(),
                name: "Work B".into(),
                ..Default::default()
            }],
            health: None,
            ..Default::default()
        }),
    );
    let refreshed = recv_board(ws_full, |b| b.workspaces.len() == 2);
    assert_eq!(
        refreshed
            .nodes
            .iter()
            .find(|n| n.node_id == "node-a")
            .and_then(|n| n.health),
        Some(alpha_updated)
    );
    assert_eq!(
        refreshed
            .nodes
            .iter()
            .find(|n| n.node_id == "node-b")
            .and_then(|n| n.health),
        Some(bravo_initial)
    );

    // Disconnecting node-a clears its health immediately on both BoardSummary and subsequent Pong replies.
    let _ = ws_alpha.close(None);
    let _ = ws_alpha.get_ref().shutdown(std::net::Shutdown::Both);
    let offline_board = recv_board(ws_full, |b| b.nodes.iter().any(|n| n.node_id == "node-a" && !n.online));
    let node_a_entry = offline_board
        .nodes
        .iter()
        .find(|n| n.node_id == "node-a")
        .expect("node-a summary");
    assert!(!node_a_entry.online);
    assert_eq!(node_a_entry.health, None);

    send_payload(
        ws_full,
        EnvelopePayload::Ping(Ping {
            seq: 60,
            sent_at_ms: now,
            node_health: None,
        }),
    );
    let after_disc_pong = recv_pong(ws_full, 60);
    assert_eq!(
        after_disc_pong.node_health,
        vec![NodeHealth {
            node_id: "node-b".into(),
            health: Some(bravo_initial),
        }]
    );
}

#[test]
fn unchanged_catalog_republish_after_reconnect_broadcasts_initial_node_health() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("hub-reconnect.sqlite");
    let hub = start_hub(&fast_hub_config(db_path)).expect("start hub");
    let now = unix_now_ms();
    let (tok_node, tok_away) = hub.with_store(|s| {
        (
            s.issue_device("dev-home", "Home", DeviceRole::Full, "node-a", now)
                .expect("issue node-a")
                .bearer_token,
            s.issue_device("dev-away", "Away", DeviceRole::Full, "", now)
                .expect("issue away")
                .bearer_token,
        )
    });

    let ws_home_1 = {
        let mut ws = connect_peer(hub.local_addr(), &tok_node, "dev-home", DeviceRole::Full, "node-a");
        let h_first = mk_health(20, 100);
        send_payload(
            &mut ws,
            EnvelopePayload::NodePublish(NodePublish {
                node_id: "node-a".into(),
                catalog_rev: 1,
                workspaces: vec![WorkspaceSummary {
                    node_id: "node-a".into(),
                    workspace_id: "ws-1".into(),
                    name: "Work 1".into(),
                    ..Default::default()
                }],
                health: Some(h_first),
                ..Default::default()
            }),
        );
        ws
    };

    let mut ws_away = connect_peer(hub.local_addr(), &tok_away, "dev-away", DeviceRole::Full, "");
    let _ = recv_board(&mut ws_away, |b| {
        b.nodes.iter().any(|n| n.node_id == "node-a" && n.health.is_some())
    });

    // Disconnect the home node so RAM health clears, then reconnect and republish the exact same catalog.
    let mut ws_home_1 = ws_home_1;
    let _ = ws_home_1.close(None);
    let _ = ws_home_1.get_ref().shutdown(std::net::Shutdown::Both);
    drop(ws_home_1);
    let _ = recv_board(&mut ws_away, |b| {
        b.nodes
            .iter()
            .any(|n| n.node_id == "node-a" && !n.online && n.health.is_none())
    });

    let mut ws_home_2 = connect_peer(hub.local_addr(), &tok_node, "dev-home", DeviceRole::Full, "node-a");
    let h_restarted = mk_health(44, 15);
    send_payload(
        &mut ws_home_2,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "node-a".into(),
            catalog_rev: 1,
            workspaces: vec![WorkspaceSummary {
                node_id: "node-a".into(),
                workspace_id: "ws-1".into(),
                name: "Work 1".into(),
                ..Default::default()
            }],
            health: Some(h_restarted),
            ..Default::default()
        }),
    );

    // Even though the persisted SQLite catalog did not change, the connected away device gets h_restarted at once.
    let reconnected_board = recv_board(&mut ws_away, |b| {
        b.nodes
            .iter()
            .any(|n| n.node_id == "node-a" && n.online && n.health == Some(h_restarted))
    });
    assert_eq!(reconnected_board.workspaces.len(), 1);
}

#[test]
fn hub_relays_a_changed_desktop_list_from_ram_and_drops_it_with_the_home() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub.sqlite"))).expect("start hub");
    let now = unix_now_ms();
    let (tok_home, tok_away) = hub.with_store(|s| {
        (
            s.issue_device("dev-home", "Home", DeviceRole::Full, "node-a", now)
                .expect("issue home")
                .bearer_token,
            s.issue_device("dev-away", "Away", DeviceRole::Full, "", now)
                .expect("issue away")
                .bearer_token,
        )
    });
    let mut home = connect_peer(hub.local_addr(), &tok_home, "dev-home", DeviceRole::Full, "node-a");
    let mut away = connect_peer(hub.local_addr(), &tok_away, "dev-away", DeviceRole::Full, "");
    let workshop = |reach: DesktopReach| DesktopTarget {
        target_id: "workshop".into(),
        reach: reach as i32,
        ..Default::default()
    };
    let publish = |rev: u64, desktops: Vec<DesktopTarget>| {
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "node-a".into(),
            catalog_rev: rev,
            desktops,
            ..Default::default()
        })
    };
    let shows = |b: &BoardSummary, expected: &[DesktopTarget]| b.nodes.iter().any(|n| n.desktops == expected);

    for (rev, reach) in [(1, DesktopReach::Online), (2, DesktopReach::Offline)] {
        send_payload(&mut home, publish(rev, vec![workshop(reach)]));
        recv_board(&mut away, |b| shows(b, &[workshop(reach)]));
    }
    let stored = hub.with_store(|s| s.board_summary()).expect("stored board");
    assert!(stored.nodes.iter().all(|n| n.desktops.is_empty()));

    send_payload(&mut home, publish(3, Vec::new()));
    recv_board(&mut away, |b| b.nodes.iter().any(|n| n.online && n.desktops.is_empty()));

    send_payload(&mut home, publish(4, vec![workshop(DesktopReach::Online)]));
    recv_board(&mut away, |b| shows(b, &[workshop(DesktopReach::Online)]));
    drop(home);
    recv_board(&mut away, |b| {
        b.nodes.iter().any(|n| !n.online && n.desktops.is_empty())
    });
}
