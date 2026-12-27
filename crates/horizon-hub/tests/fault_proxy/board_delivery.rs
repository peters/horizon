//! Each summary is the complete board. A session gets the newest one, and only when it can be new for the peer.

use horizon_sync_protocol::Ping;

use super::back_pressure::BusyLink;
use super::*;

const PUBLISHES: u64 = 50;
const PANELS: usize = 40;
const READ_WITHIN: Duration = Duration::from_secs(20);

/// The boards that arrive before the answer to a ping, which the hub puts after them.
fn boards_before_pong(ws: &mut WebSocket<TcpStream>, seq: u64) -> Vec<BoardSummary> {
    let sent_at_ms = unix_now_ms();
    send_payload(
        ws,
        EnvelopePayload::Ping(Ping {
            seq,
            sent_at_ms,
            node_health: None,
        }),
    );
    let mut boards = Vec::new();
    let pong = recv_until(ws, READ_WITHIN, |payload| match payload {
        EnvelopePayload::BoardSummary(board) => {
            boards.push(board.clone());
            false
        }
        EnvelopePayload::Pong(pong) => pong.seq == seq,
        _ => false,
    });
    assert!(pong.is_some(), "the hub must answer the ping");
    boards
}

fn encoded_len(board: &BoardSummary) -> usize {
    let payload = Some(EnvelopePayload::BoardSummary(board.clone()));
    encode_envelope(&SyncEnvelope { payload }).expect("encode").len()
}

fn online_nodes(board: &BoardSummary) -> Vec<&str> {
    let online = board.nodes.iter().filter(|node| node.online);
    online.map(|node| node.node_id.as_str()).collect()
}

#[test]
fn a_blocked_client_gets_only_the_newest_board() {
    let mut link = BusyLink::start(Duration::from_secs(15));
    assert_eq!(boards_before_pong(&mut link.viewer, u64::MAX).len(), 1);
    link.stall_until_full();

    let panels: Vec<String> = (0..PANELS).map(|i| format!("panel-{i:02}")).collect();
    let mut panels: Vec<&str> = panels.iter().map(String::as_str).collect();
    panels[0] = "pa-1";
    for publish in 1..=PUBLISHES {
        let mut catalog = sample_publish("node-a", "ws-a", &panels, publish + 1);
        catalog.panels[0].title = format!("title {publish}");
        send_payload(&mut link.node, EnvelopePayload::NodePublish(catalog));
    }
    assert_eq!(
        boards_before_pong(&mut link.node, 1).last().map(|b| b.panels.len()),
        Some(PANELS),
        "the hub must store the publishes before the link opens"
    );

    link.proxy.set_half_open(false);
    let boards = boards_before_pong(&mut link.viewer, u64::MAX - 1);
    let bytes: usize = boards.iter().map(encoded_len).sum();
    println!("boards after {PUBLISHES} publishes: {}, bytes: {bytes}", boards.len());
    let titles: Vec<_> = boards.iter().map(|b| b.panels[0].title.as_str()).collect();
    assert_eq!(titles, [format!("title {PUBLISHES}")], "{bytes} bytes of boards");
}

#[test]
fn a_client_that_connects_gets_the_board_alone() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub.sqlite"))).expect("start hub");
    let (tok_a, tok_b, tok_v) = issue_trio(&hub);
    let tok_w = hub
        .with_store(|s| s.issue_device("dev-w", "Second viewer", DeviceRole::Full, "", unix_now_ms()))
        .expect("issue token")
        .bearer_token
        .to_string();
    let connect =
        |token: &str, id: &str, node: &str| connect_peer(hub.local_addr(), token, id, DeviceRole::Full, node).0;

    let mut node_a = connect(&tok_a, "dev-a", "node-a");
    let publish = sample_publish("node-a", "ws-a", &["pa-1"], 1);
    send_payload(&mut node_a, EnvelopePayload::NodePublish(publish));
    boards_before_pong(&mut node_a, 1);
    let mut viewer = connect(&tok_v, "dev-v", "");
    assert_eq!(boards_before_pong(&mut viewer, 1).len(), 1);
    boards_before_pong(&mut node_a, 2);

    let mut second = connect(&tok_w, "dev-w", "");
    let boards = boards_before_pong(&mut second, 1);
    assert_eq!(boards.len(), 1);
    assert_eq!(boards[0].panels.len(), 1, "the new client gets the complete board");
    assert_eq!(boards_before_pong(&mut viewer, 2).len(), 0);
    assert_eq!(boards_before_pong(&mut node_a, 3).len(), 0);

    let mut node_b = connect(&tok_b, "dev-b", "node-b");
    for (ws, seq) in [(&mut node_b, 1), (&mut viewer, 3), (&mut second, 2), (&mut node_a, 4)] {
        let boards = boards_before_pong(ws, seq);
        assert_eq!(boards.len(), 1, "a home that connects changes the board");
        assert_eq!(online_nodes(&boards[0]), ["node-a", "node-b"]);
    }
}
