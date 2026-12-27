//! The order in which a device gets the results of its inputs, and that each result keeps its input number.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms, ws_transport_config};
use horizon_sync_protocol::{
    ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, Hello, InputOutcome, InputStatus, PROTOCOL_VERSION,
    Ping, Pong, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope,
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

/// The next message of the hub, or nothing when it sends none for a short time.
fn read(ws: &mut Ws) -> Option<EnvelopePayload> {
    match ws.read() {
        Ok(Message::Binary(bytes)) => decode_and_sanitize_envelope(&bytes).expect("envelope").payload,
        Ok(_) => None,
        Err(tungstenite::Error::Io(err)) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => None,
        Err(err) => panic!("read: {err}"),
    }
}

/// The next batch of results and the `Ping` that asks for its receipt, or nothing after `wait`.
fn next_results(ws: &mut Ws, wait: Duration) -> Option<(Vec<InputStatus>, Ping)> {
    let deadline = Instant::now() + wait;
    let mut batch = Vec::new();
    while Instant::now() < deadline {
        match read(ws) {
            Some(EnvelopePayload::InputStatus(status)) => batch.push(status),
            Some(EnvelopePayload::Ping(ping)) if ping.seq & RECEIPT_BIT != 0 => return Some((batch, ping)),
            _ => {}
        }
    }
    assert!(batch.is_empty(), "results {batch:?} without a receipt request");
    None
}

/// The numbers of the next batch, as [`next_results`].
fn next_batch(ws: &mut Ws, wait: Duration) -> Option<(Vec<u64>, Ping)> {
    next_results(ws, wait).map(|(batch, ping)| (batch.iter().map(|status| status.input_seq).collect(), ping))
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
            node_health: Vec::new(),
        }),
    );
}

/// The hub refuses this input at once, because the role cannot type.
fn send_refused_input(ws: &mut Ws, input_seq: u64) {
    send(
        ws,
        EnvelopePayload::ClientInput(ClientInput {
            device_id: "away".into(),
            input_seq,
            target_node_id: "home".into(),
            target_panel_id: "shell".into(),
            created_at_ms: unix_now_ms(),
            ttl_ms: 5_000,
            payload: Some(ClientInputPayload::RawBytes(b"x".to_vec())),
            ..Default::default()
        }),
    );
}

/// The result that the hub has for this input. No other input has the same one.
fn stored_result(seq: u64) -> (InputOutcome, String) {
    let outcome = if seq.is_multiple_of(3) {
        InputOutcome::TargetMissing
    } else {
        InputOutcome::Delivered
    };
    (outcome, format!("result {seq}"))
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
        let (outcome, detail) = stored_result(seq);
        db.execute(
            "INSERT INTO input_queue VALUES ('away', ?1, 'home', 'shell', 0, 0, X'', ?2, ?3, ?4)",
            params![
                i64::try_from(seq).expect("sequence"),
                outcome as i32,
                detail,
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

    // The result of this input waits behind the batch that has no receipt yet.
    send_refused_input(&mut ws, 202);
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

#[test]
fn each_result_keeps_its_number_when_old_and_new_results_change_place_over_two_returns() {
    let tmp = tempfile::tempdir().expect("directory");
    let path = tmp.path().join("hub.sqlite");
    let (hub, token) = hub_with_results(&path, 130);
    // The device never confirmed 40, and its number is lower than the last confirmed one.
    let changed = Connection::open(&path)
        .expect("hub database")
        .execute("UPDATE input_queue SET status_delivered = 0 WHERE input_seq = 40", [])
        .expect("a result without a receipt");
    assert_eq!(changed, 1);

    let mut ws = connect(hub.local_addr(), &token);
    assert_eq!(expect_batch(&mut ws).0, [40, 131]);
    drop(ws);

    let mut ws = connect(hub.local_addr(), &token);
    let (batch, ping) = expect_batch(&mut ws);
    assert_eq!(batch, [40, 131], "a cut before the receipt loses no new result");
    confirm(&mut ws, ping);
    assert_eq!(expect_batch(&mut ws).0, (1..=64).collect::<Vec<_>>());
    send_refused_input(&mut ws, 132);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !matches!(read(&mut ws), Some(EnvelopePayload::InputAck(ack)) if ack.acked_input_seq == 132) {
        assert!(Instant::now() < deadline, "the hub must take the input");
    }
    drop(ws);

    let mut ws = connect(hub.local_addr(), &token);
    let mut expected: BTreeMap<_, _> = (1..=131).map(|seq| (seq, stored_result(seq))).collect();
    expected.insert(132, (InputOutcome::RoleDenied, String::new()));
    let mut order = Vec::new();
    let mut device = BTreeMap::new();
    while device.len() < expected.len() {
        let (batch, ping) = next_results(&mut ws, Duration::from_secs(10)).expect("a batch of results");
        for status in batch {
            assert_eq!(status.device_id, "away");
            order.push(status.input_seq);
            device.insert(status.input_seq, (status.outcome(), status.detail));
        }
        confirm(&mut ws, ping);
    }
    assert_eq!(
        next_batch(&mut ws, Duration::from_millis(500)),
        None,
        "nothing goes two times"
    );
    assert_eq!(device, expected, "each result with its own number");
    assert_eq!(
        order,
        std::iter::once(132).chain(1..=131).collect::<Vec<_>>(),
        "the new result first, and each result one time"
    );
}
