use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_NETWORK_SHARE_V1, DeviceRole, EnvelopePayload, Hello, NetworkShareOffer, NetworkStreamOutcome,
    NetworkStreamResult, NetworkStreamWindow, PROTOCOL_VERSION, Ping, Pong, SyncEnvelope, Welcome,
    decode_and_sanitize_envelope, encode_envelope,
};
use tungstenite::client::client_with_config;
use tungstenite::{Message, WebSocket};

use crate::{HubConfig, HubHandle, build_pairing_ws_request, start_hub, ws_transport_config};

use super::{
    ActiveShare, EndShareSignal, MAX_NETWORK_CONTROL_QUEUE, MAX_NETWORK_STREAM_DATA_BYTES, NetworkStream, StreamEntry,
    StreamPhase, StreamRx, StreamTx, collect_network_share_turn, end_active_share, push_network_control_or_overflow,
};

fn start_test_hub(tmp: &tempfile::TempDir) -> HubHandle {
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    cfg.ping_interval = Duration::from_secs(2);
    cfg.silence_timeout = Duration::from_secs(10);
    cfg.hello_timeout = Duration::from_secs(5);
    cfg.flush_interval = Duration::from_millis(30);
    start_hub(&cfg).expect("start hub")
}

fn send_payload(ws: &mut WebSocket<TcpStream>, payload: EnvelopePayload) -> bool {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).is_ok()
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
                    let _ = send_payload(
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
            Ok(Message::Close(_)) => return None,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return None,
        }
    }
    None
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    pred()
}

fn pair_and_connect(hub: &HubHandle, device_id: &str, name: &str) -> (WebSocket<TcpStream>, Welcome) {
    let code = hub
        .create_pairing_code(DeviceRole::Full, "", 60_000, false)
        .expect("pairing code")
        .pairing_code
        .to_string();
    let url = format!("ws://{}/sync", hub.local_addr());
    let req = build_pairing_ws_request(&url, &code, device_id, name).expect("pair req");
    let stream = TcpStream::connect(hub.local_addr()).expect("tcp");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("handshake read timeout");
    let (mut ws, _) = client_with_config(req, stream, Some(ws_transport_config())).expect("upgrade");
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(20)))
        .expect("read timeout");
    assert!(send_payload(
        &mut ws,
        EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: device_id.into(),
            display_name: name.into(),
            role: DeviceRole::Full as i32,
            capabilities: vec![CAPABILITY_NETWORK_SHARE_V1.into()],
            ..Default::default()
        }),
    ));
    let welcome = match recv_until(&mut ws, Duration::from_secs(5), |p| {
        matches!(p, EnvelopePayload::Welcome(_))
    }) {
        Some(EnvelopePayload::Welcome(w)) => w,
        other => panic!("expected Welcome, got {other:?}"),
    };
    (ws, welcome)
}

fn send_offer(ws: &mut WebSocket<TcpStream>, active: bool, label: &str, cidrs: &[&str]) {
    assert!(send_payload(
        ws,
        EnvelopePayload::NetworkShareOffer(NetworkShareOffer {
            active,
            label: label.into(),
            cidrs: cidrs.iter().map(|c| (*c).into()).collect(),
        }),
    ));
}

fn open_scripted_stream(ws: &mut WebSocket<TcpStream>, hub: &HubHandle, host: &str, port: u16) -> NetworkStream {
    std::thread::scope(|s| {
        let opener = s.spawn(|| hub.open_network_stream(host, port));
        let open = match recv_until(ws, Duration::from_secs(5), |p| {
            matches!(p, EnvelopePayload::NetworkStreamOpen(_))
        }) {
            Some(EnvelopePayload::NetworkStreamOpen(o)) => o,
            other => panic!("expected NetworkStreamOpen, got {other:?}"),
        };
        assert!(send_payload(
            ws,
            EnvelopePayload::NetworkStreamResult(NetworkStreamResult {
                stream_id: open.stream_id,
                outcome: NetworkStreamOutcome::Opened as i32,
            }),
        ));
        let mut stream = opener.join().expect("join").expect("opened");
        stream.set_read_timeout(Some(Duration::from_secs(5)));
        stream.set_write_timeout(Some(Duration::from_secs(5)));
        stream
    })
}

fn assert_ping_alive(ws: &mut WebSocket<TcpStream>, seq: u64) {
    assert!(send_payload(
        ws,
        EnvelopePayload::Ping(Ping {
            seq,
            sent_at_ms: seq,
            node_health: None
        })
    ));
    assert!(matches!(
        recv_until(ws, Duration::from_secs(5), |p| matches!(
            p,
            EnvelopePayload::Pong(pong) if pong.seq == seq
        )),
        Some(EnvelopePayload::Pong(_))
    ));
}

#[test]
fn sync_network_share_control_queue_overflow_ends_share_and_disconnects_only_stalled_session() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);

    let (mut stalled_ws, _) = pair_and_connect(&hub, "dev-stalled", "Stalled Device");
    let (mut sibling_ws, _) = pair_and_connect(&hub, "dev-sibling", "Sibling Device");

    send_offer(&mut stalled_ws, true, "Stalled LAN", &["192.168.10.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_some_and(|s| s.device_id == "dev-stalled")
    }));

    let mut stream_1 = open_scripted_stream(&mut stalled_ws, &hub, "192.168.10.10", 8080);
    let mut stream_2 = open_scripted_stream(&mut stalled_ws, &hub, "192.168.10.11", 8081);
    let stream_1_id = stream_1.stream_id();

    // `stalled_ws` stops reading here. Fill its outbound network control queue to the cap and push one more entry.
    {
        let mut st = hub.shared().lock();
        let conn_id = st.network_share.active.as_ref().expect("active share").conn_id;
        let slot = st.sessions.get_mut(&conn_id).expect("stalled session");
        while slot.network_control.len() < MAX_NETWORK_CONTROL_QUEUE {
            assert!(
                slot.push_network_control(EnvelopePayload::NetworkStreamWindow(NetworkStreamWindow {
                    stream_id: stream_1_id,
                    credit_bytes: 1,
                },))
            );
        }
        assert!(!push_network_control_or_overflow(
            &mut st,
            conn_id,
            EnvelopePayload::NetworkStreamWindow(NetworkStreamWindow {
                stream_id: stream_1_id,
                credit_bytes: 65_536,
            }),
        ));
        assert!(st.network_share.active.is_none());
        assert!(
            st.sessions
                .get(&conn_id)
                .expect("session before unregister")
                .disconnect
                .load(std::sync::atomic::Ordering::Acquire)
        );
    }

    // The active share ended and every local stream sees the close immediately.
    assert!(hub.network_share_status().is_none());
    let mut buf = [0u8; 16];
    assert_eq!(stream_1.read(&mut buf).expect("stream 1 eof"), 0);
    assert_eq!(stream_2.read(&mut buf).expect("stream 2 eof"), 0);
    assert_eq!(
        stream_1.write(b"x").expect_err("stream 1 closed").kind(),
        ErrorKind::BrokenPipe
    );
    assert_eq!(
        stream_2.write(b"x").expect_err("stream 2 closed").kind(),
        ErrorKind::BrokenPipe
    );

    // The stalled session disconnects through the hub disconnect flag.
    assert!(wait_until(Duration::from_secs(5), || {
        hub.devices()
            .expect("devices")
            .iter()
            .any(|d| d.device_id == "dev-stalled" && !d.online)
    }));
    assert!(recv_until(&mut stalled_ws, Duration::from_secs(5), |_| false).is_none());

    // The sibling device's session is unaffected and can take over sharing.
    assert_ping_alive(&mut sibling_ws, 42);
    assert!(
        hub.devices()
            .expect("devices")
            .iter()
            .any(|d| d.device_id == "dev-sibling" && d.online)
    );
    send_offer(&mut sibling_ws, true, "Sibling LAN", &["192.168.20.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_some_and(|s| s.device_id == "dev-sibling")
    }));
}

#[test]
fn sync_network_share_end_active_share_on_full_control_queue_still_closes_all_local_streams() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);

    let (mut stalled_ws, _) = pair_and_connect(&hub, "dev-full-q", "Full Queue Device");
    let (mut sibling_ws, _) = pair_and_connect(&hub, "dev-keep", "Healthy Device");

    send_offer(&mut stalled_ws, true, "Full Q LAN", &["192.168.10.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_some_and(|s| s.device_id == "dev-full-q")
    }));

    let mut stream_1 = open_scripted_stream(&mut stalled_ws, &hub, "192.168.10.10", 8080);
    let mut stream_2 = open_scripted_stream(&mut stalled_ws, &hub, "192.168.10.11", 8081);
    let stream_1_id = stream_1.stream_id();

    {
        let mut st = hub.shared().lock();
        let conn_id = st.network_share.active.as_ref().expect("active share").conn_id;
        let slot = st.sessions.get_mut(&conn_id).expect("session");
        while slot.network_control.len() < MAX_NETWORK_CONTROL_QUEUE {
            assert!(
                slot.push_network_control(EnvelopePayload::NetworkStreamWindow(NetworkStreamWindow {
                    stream_id: stream_1_id,
                    credit_bytes: 1,
                },))
            );
        }
        end_active_share(&mut st, "home_stopped", EndShareSignal::CloseStreamsAndNotifyInactive);
        assert!(
            st.sessions
                .get(&conn_id)
                .expect("session before unregister")
                .disconnect
                .load(std::sync::atomic::Ordering::Acquire)
        );
    }

    assert!(hub.network_share_status().is_none());
    let mut buf = [0u8; 16];
    assert_eq!(stream_1.read(&mut buf).expect("stream 1 eof"), 0);
    assert_eq!(stream_2.read(&mut buf).expect("stream 2 eof"), 0);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.devices()
            .expect("devices")
            .iter()
            .any(|d| d.device_id == "dev-full-q" && !d.online)
    }));
    assert_ping_alive(&mut sibling_ws, 7);
}

/// Each step takes one data frame. The client drops the data of a stream after its close.
#[test]
fn sync_network_share_streams_take_turns_and_close_after_their_last_data() {
    const CONNECTION: u64 = 77;
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let streams = [1, 2].map(|id| (id, Arc::new(StreamRx::new()), Arc::new(StreamTx::new())));
    hub.shared().lock().network_share.active = Some(ActiveShare {
        generation: 1,
        conn_id: CONNECTION,
        device_id: "dev-away".into(),
        device_label: "away".into(),
        network_label: "lan".into(),
        cidrs: Vec::new(),
        cidr_strings: Vec::new(),
        next_stream_id: 3,
        streams: streams
            .iter()
            .map(|(id, rx, tx)| {
                let entry = StreamEntry {
                    host: "192.168.10.10".into(),
                    port: 8080,
                    phase: StreamPhase::Open,
                    hub_send_window: 1024 * 1024,
                    device_send_window: 0,
                    rx: Arc::clone(rx),
                    tx: Arc::clone(tx),
                    bytes_to_device: 0,
                    bytes_from_device: 0,
                };
                (*id, entry)
            })
            .collect(),
        round_robin_cursor: 0,
        total_bytes_to_device: 0,
        total_bytes_from_device: 0,
    });
    // The program closes its stream at once. The data that it wrote still goes to the client.
    for (id, rx, tx) in streams {
        let mut stream = NetworkStream::new(Arc::clone(hub.shared()), 1, id, rx, tx);
        stream
            .write_all(&vec![7; MAX_NETWORK_STREAM_DATA_BYTES + 100])
            .expect("write");
    }

    let mut sent = Vec::new();
    loop {
        let mut step = Vec::new();
        collect_network_share_turn(&mut hub.shared().lock(), CONNECTION, &mut step);
        if step.is_empty() {
            break;
        }
        sent.extend(step.into_iter().map(|envelope| match envelope.payload {
            Some(EnvelopePayload::NetworkStreamData(data)) => (data.stream_id, data.data.len()),
            Some(EnvelopePayload::NetworkStreamClose(close)) => (close.stream_id, 0),
            other => panic!("unexpected frame {other:?}"),
        }));
    }

    let full = MAX_NETWORK_STREAM_DATA_BYTES;
    assert_eq!(sent, [(1, full), (2, full), (1, 100), (1, 0), (2, 100), (2, 0)]);
}
