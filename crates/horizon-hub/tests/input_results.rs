//! The order in which a device gets the results of its inputs.

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms, ws_transport_config};
use horizon_sync_protocol::{
    ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, Hello, InputOutcome, PROTOCOL_VERSION, Ping, Pong,
    SyncEnvelope, decode_and_sanitize_envelope, encode_envelope,
};
use rusqlite::{Connection, params};
use tungstenite::client::client_with_config;
use tungstenite::{Message, WebSocket};

type Ws = WebSocket<TcpStream>;

/// The hub sets this bit in the `Ping` that asks for the receipt of a batch, and not in its heartbeat.
const RECEIPT_BIT: u64 = 1 << 63;

fn send(ws: &mut Ws, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

fn connect(addr: SocketAddr, token: &str) -> Ws {
    let request = build_bearer_ws_request(&format!("ws://{addr}/sync"), token).expect("request");
    let stream = TcpStream::connect(addr).expect("connect");
    let (mut ws, _) = client_with_config(request, stream, Some(ws_transport_config())).expect("handshake");
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(40)))
        .expect("read timeout");
    send(
        &mut ws,
        EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: "away".into(),
            role: DeviceRole::ViewAndApprove as i32,
            ..Default::default()
        }),
    );
    ws
}

/// The next batch of results and the `Ping` that asks for its receipt, or nothing after `wait`.
fn next_batch(ws: &mut Ws, wait: Duration) -> Option<(Vec<u64>, Ping)> {
    let deadline = Instant::now() + wait;
    let mut batch = Vec::new();
    while Instant::now() < deadline {
        let bytes = match ws.read() {
            Ok(Message::Binary(bytes)) => bytes,
            Ok(_) => continue,
            Err(tungstenite::Error::Io(err)) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                continue;
            }
            Err(err) => panic!("read: {err}"),
        };
        match decode_and_sanitize_envelope(&bytes).expect("envelope").payload {
            Some(EnvelopePayload::InputStatus(status)) => batch.push(status.input_seq),
            Some(EnvelopePayload::Ping(ping)) if ping.seq & RECEIPT_BIT != 0 => return Some((batch, ping)),
            _ => {}
        }
    }
    assert!(batch.is_empty(), "results {batch:?} without a receipt request");
    None
}

fn expect_batch(ws: &mut Ws) -> (Vec<u64>, Ping) {
    next_batch(ws, Duration::from_secs(10)).expect("a batch of results")
}

fn confirm(ws: &mut Ws, ping: Ping) {
    send(
        ws,
        EnvelopePayload::Pong(Pong {
            seq: ping.seq,
            sent_at_ms: ping.sent_at_ms,
        }),
    );
}

/// A hub that has the results 1 to `confirmed` with a receipt and one more without it.
fn hub_with_results(path: &Path, confirmed: u64) -> (HubHandle, String) {
    let hub = start_hub(&HubConfig::new("127.0.0.1:0".parse().expect("address"), path.into())).expect("hub");
    let token = hub
        .with_store(|store| store.issue_device("away", "away", DeviceRole::ViewAndApprove, "", unix_now_ms()))
        .expect("device")
        .bearer_token
        .to_string();
    let db = Connection::open(path).expect("hub database");
    for seq in 1..=confirmed + 1 {
        db.execute(
            "INSERT INTO input_queue VALUES ('away', ?1, 'home', 'shell', 0, 0, X'', ?2, '', ?3)",
            params![
                i64::try_from(seq).expect("sequence"),
                InputOutcome::Delivered as i32,
                seq <= confirmed
            ],
        )
        .expect("result");
    }
    (hub, token)
}

#[test]
fn a_new_result_passes_the_results_that_the_device_has_confirmed() {
    let tmp = tempfile::tempdir().expect("directory");
    let (hub, token) = hub_with_results(&tmp.path().join("hub.sqlite"), 200);
    let mut ws = connect(hub.local_addr(), &token);

    let (batch, ping) = expect_batch(&mut ws);
    assert_eq!(batch, [201], "the result without a receipt comes first");
    confirm(&mut ws, ping);

    let (batch, ping) = expect_batch(&mut ws);
    assert_eq!(batch, (1..=64).collect::<Vec<_>>(), "then the confirmed results again");

    // The hub refuses this input at once, so its result waits behind the batch that has no receipt yet.
    send(
        &mut ws,
        EnvelopePayload::ClientInput(ClientInput {
            device_id: "away".into(),
            input_seq: 202,
            target_node_id: "home".into(),
            target_panel_id: "shell".into(),
            created_at_ms: unix_now_ms(),
            ttl_ms: 5_000,
            payload: Some(ClientInputPayload::RawBytes(b"x".to_vec())),
            ..Default::default()
        }),
    );
    assert_eq!(next_batch(&mut ws, Duration::from_millis(200)), None);
    confirm(&mut ws, ping);
    let (batch, ping) = expect_batch(&mut ws);
    assert_eq!(
        batch,
        [202],
        "a new result passes the confirmed results that still wait"
    );
    confirm(&mut ws, ping);

    for expected in [65..=128, 129..=192, 193..=200] {
        let (batch, ping) = expect_batch(&mut ws);
        assert_eq!(batch, expected.collect::<Vec<_>>());
        confirm(&mut ws, ping);
    }
    assert_eq!(
        next_batch(&mut ws, Duration::from_millis(300)),
        None,
        "a result that got its receipt on this connection does not come again"
    );

    let mut again = connect(hub.local_addr(), &token);
    let mut results = Vec::new();
    while let Some((batch, ping)) = next_batch(&mut again, Duration::from_millis(500)) {
        results.extend(batch);
        confirm(&mut again, ping);
    }
    assert_eq!(
        results,
        (1..=202).collect::<Vec<_>>(),
        "a new connection gets each result again"
    );
}
