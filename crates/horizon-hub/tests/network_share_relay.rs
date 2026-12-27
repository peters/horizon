//! Hub relay tests for away-device local network sharing (`SYNC-97`, `SYNC-98`).

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use horizon_hub::{
    HubConfig, HubHandle, NetworkStream, NetworkStreamOpenError, build_pairing_ws_request, start_hub,
    ws_transport_config,
};
use horizon_sync_protocol::{
    CAPABILITY_NETWORK_SHARE_V1, DeviceRole, EnvelopePayload, Hello, MAX_NETWORK_SHARE_STREAMS,
    MAX_NETWORK_STREAM_DATA_BYTES, NETWORK_STREAM_INITIAL_WINDOW_BYTES, NetworkShareOffer, NetworkStreamClose,
    NetworkStreamData, NetworkStreamOpen, NetworkStreamOutcome, NetworkStreamResult, NetworkStreamWindow,
    PROTOCOL_VERSION, Ping, Pong, SyncEnvelope, Welcome, decode_and_sanitize_envelope, encode_envelope,
};
use tungstenite::client::client_with_config;
use tungstenite::{Message, WebSocket};

fn start_test_hub(tmp: &tempfile::TempDir) -> HubHandle {
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    cfg.ping_interval = Duration::from_secs(2);
    cfg.silence_timeout = Duration::from_secs(10);
    cfg.hello_timeout = Duration::from_secs(5);
    cfg.flush_interval = Duration::from_millis(30);
    start_hub(&cfg).expect("start hub")
}

fn ws_url(hub: &HubHandle) -> String {
    format!("ws://{}/sync", hub.local_addr())
}

fn send_payload(ws: &mut WebSocket<TcpStream>, payload: EnvelopePayload) -> bool {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).is_ok()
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

fn assert_ping_alive(ws: &mut WebSocket<TcpStream>, seq: u64) {
    assert!(send_payload(
        ws,
        EnvelopePayload::Ping(Ping {
            seq,
            sent_at_ms: seq,
            node_health: None
        }),
    ));
    assert!(matches!(
        recv_until(ws, Duration::from_secs(5), |p| matches!(
            p,
            EnvelopePayload::Pong(pong) if pong.seq == seq
        )),
        Some(EnvelopePayload::Pong(_))
    ));
}

fn pair_and_connect(
    hub: &HubHandle,
    role: DeviceRole,
    device_id: &str,
    name: &str,
    caps: Vec<String>,
) -> (WebSocket<TcpStream>, Welcome) {
    let code = hub
        .create_pairing_code(role, "", 60_000, false)
        .expect("pairing code")
        .pairing_code
        .to_string();
    let req = build_pairing_ws_request(&ws_url(hub), &code, device_id, name).expect("pair req");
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
            role: role as i32,
            capabilities: caps,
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
        stream
    })
}

fn start_tcp_echo_server(stop: Arc<AtomicBool>) -> (SocketAddr, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind echo");
    let addr = listener.local_addr().expect("echo addr");
    listener.set_nonblocking(true).expect("nonblocking");
    let handle = std::thread::spawn(move || {
        while !stop.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut conn, _)) => {
                    let stop_conn = Arc::clone(&stop);
                    std::thread::spawn(move || {
                        // macOS gives an accepted socket the nonblocking mode of its listener.
                        let _ = conn.set_nonblocking(false);
                        let _ = conn.set_read_timeout(Some(Duration::from_millis(50)));
                        let mut buf = [0u8; 16_384];
                        while !stop_conn.load(Ordering::Acquire) {
                            match conn.read(&mut buf) {
                                Ok(0) => break,
                                Ok(n) => {
                                    if conn.write_all(&buf[..n]).is_err() {
                                        break;
                                    }
                                }
                                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                                Err(_) => break,
                            }
                        }
                    });
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });
    (addr, handle)
}

struct DeviceStream {
    tcp: TcpStream,
    send_window: u32,
}

fn handle_relay_inbound(
    ws: &mut WebSocket<TcpStream>,
    streams: &mut HashMap<u64, DeviceStream>,
    echo_addr: SocketAddr,
    payload: EnvelopePayload,
) {
    match payload {
        EnvelopePayload::Ping(p) => {
            let _ = send_payload(
                ws,
                EnvelopePayload::Pong(Pong {
                    seq: p.seq,
                    sent_at_ms: p.sent_at_ms,
                    node_health: Vec::new(),
                }),
            );
        }
        EnvelopePayload::NetworkStreamOpen(open) => {
            let outcome = if matches!(open.host.as_str(), "192.168.10.10" | "echo.lan") {
                match TcpStream::connect(echo_addr) {
                    Ok(tcp) => {
                        let _ = tcp.set_nonblocking(true);
                        let _ = tcp.set_nodelay(true);
                        streams.insert(
                            open.stream_id,
                            DeviceStream {
                                tcp,
                                send_window: NETWORK_STREAM_INITIAL_WINDOW_BYTES,
                            },
                        );
                        NetworkStreamOutcome::Opened
                    }
                    Err(_) => NetworkStreamOutcome::Unreachable,
                }
            } else {
                NetworkStreamOutcome::RefusedScope
            };
            let _ = send_payload(
                ws,
                EnvelopePayload::NetworkStreamResult(NetworkStreamResult {
                    stream_id: open.stream_id,
                    outcome: outcome as i32,
                }),
            );
        }
        EnvelopePayload::NetworkStreamData(data) => {
            if let Some(ds) = streams.get_mut(&data.stream_id) {
                let _ = ds.tcp.set_nonblocking(false);
                if ds.tcp.write_all(&data.data).is_ok() {
                    let _ = ds.tcp.set_nonblocking(true);
                    let credit = u32::try_from(data.data.len()).unwrap_or(u32::MAX);
                    let _ = send_payload(
                        ws,
                        EnvelopePayload::NetworkStreamWindow(NetworkStreamWindow {
                            stream_id: data.stream_id,
                            credit_bytes: credit,
                        }),
                    );
                } else {
                    streams.remove(&data.stream_id);
                    let _ = send_payload(
                        ws,
                        EnvelopePayload::NetworkStreamClose(NetworkStreamClose {
                            stream_id: data.stream_id,
                        }),
                    );
                }
            }
        }
        EnvelopePayload::NetworkStreamWindow(win) => {
            if let Some(ds) = streams.get_mut(&win.stream_id) {
                ds.send_window = ds.send_window.saturating_add(win.credit_bytes);
            }
        }
        EnvelopePayload::NetworkStreamClose(close) => {
            streams.remove(&close.stream_id);
        }
        _ => {}
    }
}

fn pump_relay_outbound(ws: &mut WebSocket<TcpStream>, streams: &mut HashMap<u64, DeviceStream>, read_buf: &mut [u8]) {
    let mut closed_ids = Vec::new();
    for (&stream_id, ds) in streams.iter_mut() {
        while ds.send_window > 0 {
            let cap = (ds.send_window as usize).min(read_buf.len());
            match ds.tcp.read(&mut read_buf[..cap]) {
                Ok(0) => {
                    closed_ids.push(stream_id);
                    break;
                }
                Ok(n) => {
                    ds.send_window -= u32::try_from(n).unwrap_or(u32::MAX);
                    if !send_payload(
                        ws,
                        EnvelopePayload::NetworkStreamData(NetworkStreamData {
                            stream_id,
                            data: read_buf[..n].to_vec(),
                        }),
                    ) {
                        closed_ids.push(stream_id);
                        break;
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
                Err(_) => {
                    closed_ids.push(stream_id);
                    break;
                }
            }
        }
    }
    for id in closed_ids {
        streams.remove(&id);
        let _ = send_payload(
            ws,
            EnvelopePayload::NetworkStreamClose(NetworkStreamClose { stream_id: id }),
        );
    }
}

fn spawn_relay_device(
    mut ws: WebSocket<TcpStream>,
    echo_addr: SocketAddr,
    stop: Arc<AtomicBool>,
) -> std::thread::JoinHandle<WebSocket<TcpStream>> {
    std::thread::spawn(move || {
        let mut streams: HashMap<u64, DeviceStream> = HashMap::new();
        let mut read_buf = vec![0u8; MAX_NETWORK_STREAM_DATA_BYTES];
        while !stop.load(Ordering::Acquire) {
            match ws.read() {
                Ok(Message::Binary(bytes)) => {
                    let Some(payload) = decode_and_sanitize_envelope(&bytes).ok().and_then(|e| e.payload) else {
                        break;
                    };
                    handle_relay_inbound(&mut ws, &mut streams, echo_addr, payload);
                }
                Ok(Message::Close(_)) => break,
                Ok(_) => {}
                Err(tungstenite::Error::Io(ref e))
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => break,
            }
            pump_relay_outbound(&mut ws, &mut streams, &mut read_buf);
        }
        ws
    })
}

#[test]
fn sync_network_share_echo_above_window_and_close_from_both_sides() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let stop = Arc::new(AtomicBool::new(false));
    let (echo_addr, echo_join) = start_tcp_echo_server(Arc::clone(&stop));

    let (mut ws, welcome) = pair_and_connect(
        &hub,
        DeviceRole::Full,
        "dev-share-1",
        "Away Laptop",
        vec![CAPABILITY_NETWORK_SHARE_V1.into()],
    );
    assert!(welcome.capabilities.iter().any(|c| c == CAPABILITY_NETWORK_SHARE_V1));

    send_offer(&mut ws, true, "Friend LAN", &["192.168.10.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_some()
    }));
    let status = hub.network_share_status().expect("active share");
    assert_eq!(status.device_id, "dev-share-1");
    assert_eq!(status.device_label, "Away Laptop");
    assert_eq!(status.network_label, "Friend LAN");
    assert_eq!(status.cidrs, vec!["192.168.10.0/24".to_string()]);

    let device_join = spawn_relay_device(ws, echo_addr, Arc::clone(&stop));

    // Stream 1: IP literal inside CIDR, transfer 512 KiB (2x initial window) bidirectionally.
    let mut stream = hub
        .open_network_stream("192.168.10.10", echo_addr.port())
        .expect("open stream 1");
    stream.set_read_timeout(Some(Duration::from_secs(8)));
    stream.set_write_timeout(Some(Duration::from_secs(8)));

    let payload_len = (NETWORK_STREAM_INITIAL_WINDOW_BYTES as usize) * 2;
    let payload: Vec<u8> = (0..payload_len)
        .map(|i| u8::try_from(i % 251).expect("mod 251 fits u8"))
        .collect();
    let payload_send = payload.clone();
    let mut writer = stream.try_clone();
    let write_join = std::thread::spawn(move || {
        writer.write_all(&payload_send).expect("write 512 KiB");
    });

    let mut received = Vec::with_capacity(payload_len);
    let mut chunk = [0u8; 16_384];
    while received.len() < payload_len {
        let n = stream.read(&mut chunk).expect("read echo");
        assert!(n > 0, "unexpected EOF after {} bytes", received.len());
        received.extend_from_slice(&chunk[..n]);
    }
    write_join.join().expect("writer");
    assert_eq!(received, payload);

    let after_status = hub.network_share_status().expect("status");
    assert!(after_status.bytes_to_device >= payload_len as u64);
    assert!(after_status.bytes_from_device >= payload_len as u64);
    assert_eq!(after_status.open_streams, 1);

    // Local close removes the stream.
    stream.close();
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_some_and(|s| s.open_streams == 0)
    }));

    // Stream 2: DNS name goes to device; remote close yields EOF on local reader.
    let mut stream2 = hub
        .open_network_stream("echo.lan", echo_addr.port())
        .expect("open dns stream");
    stream2.set_read_timeout(Some(Duration::from_secs(5)));
    stream2.write_all(b"ping-lan").expect("write");
    let mut reply = [0u8; 8];
    stream2.read_exact(&mut reply).expect("read");
    assert_eq!(&reply, b"ping-lan");

    stop.store(true, Ordering::Release);
    let mut ws = device_join.join().expect("device join");
    assert!(send_payload(
        &mut ws,
        EnvelopePayload::NetworkStreamClose(NetworkStreamClose {
            stream_id: stream2.stream_id(),
        }),
    ));
    let mut eof_buf = [0u8; 16];
    assert_eq!(stream2.read(&mut eof_buf).expect("eof read"), 0);
    let _ = echo_join.join();
}

#[test]
fn sync_network_share_refuses_role_wrong_direction_and_unshared_frames() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);

    assert_eq!(
        hub.open_network_stream("192.168.10.10", 80).err(),
        Some(NetworkStreamOpenError::NoActiveShare)
    );

    // View & approve device cannot share.
    let (mut view_ws, _) = pair_and_connect(
        &hub,
        DeviceRole::ViewAndApprove,
        "dev-viewer",
        "Viewer",
        vec![CAPABILITY_NETWORK_SHARE_V1.into()],
    );
    send_offer(&mut view_ws, true, "Nope", &["192.168.10.0/24"]);
    assert!(matches!(
        recv_until(&mut view_ws, Duration::from_secs(5), |p| matches!(
            p,
            EnvelopePayload::Error(_)
        )),
        Some(EnvelopePayload::Error(_))
    ));
    assert!(hub.network_share_status().is_none());

    // Wrong direction: device sends NetworkStreamOpen -> fatal policy error.
    let (mut bad_dir_ws, _) = pair_and_connect(
        &hub,
        DeviceRole::Full,
        "dev-bad-dir",
        "Bad Dir",
        vec![CAPABILITY_NETWORK_SHARE_V1.into()],
    );
    assert!(send_payload(
        &mut bad_dir_ws,
        EnvelopePayload::NetworkStreamOpen(NetworkStreamOpen {
            stream_id: 1,
            host: "192.168.10.1".into(),
            port: 80,
        }),
    ));
    assert!(matches!(
        recv_until(&mut bad_dir_ws, Duration::from_secs(5), |p| matches!(
            p,
            EnvelopePayload::Error(_)
        )),
        Some(EnvelopePayload::Error(_))
    ));

    // Stream frames without active share are ignored and the session stays alive.
    let (mut ws, _) = pair_and_connect(
        &hub,
        DeviceRole::Full,
        "dev-full",
        "Full Device",
        vec![CAPABILITY_NETWORK_SHARE_V1.into()],
    );
    assert!(send_payload(
        &mut ws,
        EnvelopePayload::NetworkStreamData(NetworkStreamData {
            stream_id: 99,
            data: vec![1, 2, 3],
        }),
    ));
    assert_ping_alive(&mut ws, 1);
}

#[test]
fn sync_network_share_refuses_scope_unknown_stream_and_window_violation() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let (mut ws, _) = pair_and_connect(
        &hub,
        DeviceRole::Full,
        "dev-scope",
        "Scope Device",
        vec![CAPABILITY_NETWORK_SHARE_V1.into()],
    );
    send_offer(&mut ws, true, "Lab", &["192.168.10.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_some()
    }));

    // Hub rejects IP literals outside offered ranges without sending NetworkStreamOpen.
    assert_eq!(
        hub.open_network_stream("10.0.0.1", 80).err(),
        Some(NetworkStreamOpenError::RefusedScope)
    );
    assert_eq!(
        hub.open_network_stream("127.0.0.1", 80).err(),
        Some(NetworkStreamOpenError::RefusedScope)
    );

    // Unknown stream data is ignored and session stays alive.
    assert!(send_payload(
        &mut ws,
        EnvelopePayload::NetworkStreamData(NetworkStreamData {
            stream_id: 4242,
            data: vec![9, 9],
        }),
    ));
    assert_ping_alive(&mut ws, 2);

    // Device refuses scope for a DNS name.
    std::thread::scope(|s| {
        let opener = s.spawn(|| hub.open_network_stream("secret.local", 80));
        let open = match recv_until(&mut ws, Duration::from_secs(5), |p| {
            matches!(p, EnvelopePayload::NetworkStreamOpen(_))
        }) {
            Some(EnvelopePayload::NetworkStreamOpen(o)) => o,
            other => panic!("expected NetworkStreamOpen, got {other:?}"),
        };
        assert!(send_payload(
            &mut ws,
            EnvelopePayload::NetworkStreamResult(NetworkStreamResult {
                stream_id: open.stream_id,
                outcome: NetworkStreamOutcome::RefusedScope as i32,
            }),
        ));
        assert_eq!(
            opener.join().expect("join").err(),
            Some(NetworkStreamOpenError::Outcome(NetworkStreamOutcome::RefusedScope))
        );
    });

    // Window violation: device sends > 262_144 bytes without local reads -> hub closes that stream.
    let stream = open_scripted_stream(&mut ws, &hub, "192.168.10.20", 8080);
    let sid = stream.stream_id();
    for _ in 0..8 {
        assert!(send_payload(
            &mut ws,
            EnvelopePayload::NetworkStreamData(NetworkStreamData {
                stream_id: sid,
                data: vec![0x55; MAX_NETWORK_STREAM_DATA_BYTES],
            }),
        ));
    }
    assert!(send_payload(
        &mut ws,
        EnvelopePayload::NetworkStreamData(NetworkStreamData {
            stream_id: sid,
            data: vec![0xff],
        }),
    ));
    let closed = recv_until(
        &mut ws,
        Duration::from_secs(5),
        |p| matches!(p, EnvelopePayload::NetworkStreamClose(c) if c.stream_id == sid),
    );
    assert!(closed.is_some(), "hub must close stream that exceeds window");
    assert_ping_alive(&mut ws, 3);
}

#[test]
fn sync_network_share_enforces_16_stream_limit_and_slow_client_isolation() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let stop = Arc::new(AtomicBool::new(false));
    let (echo_addr, echo_join) = start_tcp_echo_server(Arc::clone(&stop));

    let (mut ws, _) = pair_and_connect(
        &hub,
        DeviceRole::Full,
        "dev-limit",
        "Limit Device",
        vec![CAPABILITY_NETWORK_SHARE_V1.into()],
    );
    send_offer(&mut ws, true, "Busy LAN", &["192.168.10.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_some()
    }));

    let device_join = spawn_relay_device(ws, echo_addr, Arc::clone(&stop));

    let mut streams = Vec::with_capacity(MAX_NETWORK_SHARE_STREAMS);
    for _ in 0..MAX_NETWORK_SHARE_STREAMS {
        let mut s = hub
            .open_network_stream("192.168.10.10", echo_addr.port())
            .expect("open within 16 limit");
        s.set_read_timeout(Some(Duration::from_secs(5)));
        s.set_write_timeout(Some(Duration::from_secs(5)));
        streams.push(s);
    }

    assert_eq!(
        hub.open_network_stream("192.168.10.10", echo_addr.port()).err(),
        Some(NetworkStreamOpenError::StreamLimit)
    );

    // Fill stream 0's receive window completely without reading it (simulating a slow local client).
    let fill = vec![0xaa; NETWORK_STREAM_INITIAL_WINDOW_BYTES as usize];
    streams[0].write_all(&fill).expect("write to slow stream");
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status()
            .is_some_and(|s| s.bytes_from_device >= u64::from(NETWORK_STREAM_INITIAL_WINDOW_BYTES))
    }));

    // Stream 1 still flows freely without being blocked by slow stream 0.
    let probe = vec![0x33; 65_536];
    streams[1].write_all(&probe).expect("write to fast stream");
    let mut got = vec![0u8; probe.len()];
    streams[1].read_exact(&mut got).expect("read from fast stream");
    assert_eq!(got, probe);

    stop.store(true, Ordering::Release);
    drop(streams);
    let _ = device_join.join();
    let _ = echo_join.join();
}

fn recv_stream_closes_then_inactive_offer(
    ws: &mut WebSocket<TcpStream>,
    expected_stream_ids: &[u64],
    timeout: Duration,
) {
    let mut closed_ids = Vec::new();
    let offer = recv_until(ws, timeout, |p| match p {
        EnvelopePayload::NetworkStreamClose(c) => {
            closed_ids.push(c.stream_id);
            false
        }
        EnvelopePayload::NetworkShareOffer(_) => true,
        _ => false,
    });
    for &expected in expected_stream_ids {
        assert!(
            closed_ids.contains(&expected),
            "expected NetworkStreamClose({expected}) before inactive NetworkShareOffer, got closes {closed_ids:?}"
        );
    }
    let Some(EnvelopePayload::NetworkShareOffer(offer)) = offer else {
        panic!("expected inactive NetworkShareOffer after stream closes, got {offer:?}");
    };
    assert!(!offer.active, "hub end signal must have active = false");
    assert!(offer.label.is_empty(), "hub end signal must have empty label");
    assert!(offer.cidrs.is_empty(), "hub end signal must have no cidrs");
}

fn assert_no_network_share_offer_before_pong(ws: &mut WebSocket<TcpStream>, seq: u64) {
    assert!(send_payload(
        ws,
        EnvelopePayload::Ping(Ping {
            seq,
            sent_at_ms: seq,
            node_health: None
        })
    ));
    let mut saw_offer = false;
    let got = recv_until(ws, Duration::from_secs(5), |p| match p {
        EnvelopePayload::NetworkShareOffer(_) => {
            saw_offer = true;
            false
        }
        EnvelopePayload::Pong(pong) if pong.seq == seq => true,
        _ => false,
    });
    assert!(matches!(got, Some(EnvelopePayload::Pong(_))), "expected Pong({seq})");
    assert!(!saw_offer, "hub must not send NetworkShareOffer back on device stop");
}

#[test]
fn sync_network_share_replacement_inactive_session_close_home_stop_and_revoke() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let (mut first_ws, _) = pair_and_connect(
        &hub,
        DeviceRole::Full,
        "dev-a",
        "Device A",
        vec![CAPABILITY_NETWORK_SHARE_V1.into()],
    );
    let (mut second_ws, _) = pair_and_connect(
        &hub,
        DeviceRole::Full,
        "dev-b",
        "Device B",
        vec![CAPABILITY_NETWORK_SHARE_V1.into()],
    );
    let mut eof = [0u8; 8];

    // 1. Second device replaces first device: closes its streams, then sends inactive NetworkShareOffer.
    send_offer(&mut first_ws, true, "LAN A", &["192.168.10.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_some_and(|s| s.device_id == "dev-a")
    }));
    let mut replaced_stream_1 = open_scripted_stream(&mut first_ws, &hub, "192.168.10.10", 80);
    let mut replaced_stream_2 = open_scripted_stream(&mut first_ws, &hub, "192.168.10.11", 81);
    let replaced_ids = [replaced_stream_1.stream_id(), replaced_stream_2.stream_id()];
    send_offer(&mut second_ws, true, "LAN B", &["192.168.10.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_some_and(|s| s.device_id == "dev-b")
    }));
    recv_stream_closes_then_inactive_offer(&mut first_ws, &replaced_ids, Duration::from_secs(5));
    assert_eq!(replaced_stream_1.read(&mut eof).expect("eof"), 0);
    assert_eq!(replaced_stream_2.read(&mut eof).expect("eof"), 0);

    // 2. Device sends active = false: hub does not send NetworkShareOffer back.
    let mut inactive_stream = open_scripted_stream(&mut second_ws, &hub, "192.168.10.10", 80);
    send_offer(&mut second_ws, false, "", &[]);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_none()
    }));
    assert_eq!(inactive_stream.read(&mut eof).expect("eof"), 0);
    assert_no_network_share_offer_before_pong(&mut second_ws, 90);

    // 3. Home stops share: closes its streams, then sends inactive NetworkShareOffer.
    send_offer(&mut second_ws, true, "LAN B2", &["192.168.10.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_some_and(|s| s.device_id == "dev-b")
    }));
    let mut stopped_stream_1 = open_scripted_stream(&mut second_ws, &hub, "192.168.10.10", 80);
    let mut stopped_stream_2 = open_scripted_stream(&mut second_ws, &hub, "192.168.10.11", 81);
    let stopped_ids = [stopped_stream_1.stream_id(), stopped_stream_2.stream_id()];
    assert!(hub.stop_network_share());
    assert!(hub.network_share_status().is_none());
    recv_stream_closes_then_inactive_offer(&mut second_ws, &stopped_ids, Duration::from_secs(5));
    assert_eq!(stopped_stream_1.read(&mut eof).expect("eof"), 0);
    assert_eq!(stopped_stream_2.read(&mut eof).expect("eof"), 0);

    // 4. Session close ends the share.
    send_offer(&mut second_ws, true, "LAN B3", &["192.168.10.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_some_and(|s| s.device_id == "dev-b")
    }));
    let mut closed_session_stream = open_scripted_stream(&mut second_ws, &hub, "192.168.10.10", 80);
    let _ = second_ws.close(None);
    drop(second_ws);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_none()
    }));
    assert_eq!(closed_session_stream.read(&mut eof).expect("eof"), 0);

    // 5. Device revoke ends the share.
    send_offer(&mut first_ws, true, "LAN A2", &["192.168.10.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_some_and(|s| s.device_id == "dev-a")
    }));
    let mut revoked_stream = open_scripted_stream(&mut first_ws, &hub, "192.168.10.10", 80);
    assert!(hub.revoke_device("dev-a").expect("revoke"));
    assert!(hub.network_share_status().is_none());
    assert_eq!(revoked_stream.read(&mut eof).expect("eof"), 0);
}

#[test]
fn sync_network_share_stream_ids_are_not_reused_after_a_new_offer_on_the_same_session() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let (mut ws, _) = pair_and_connect(
        &hub,
        DeviceRole::Full,
        "dev-a",
        "Device A",
        vec![CAPABILITY_NETWORK_SHARE_V1.into()],
    );
    send_offer(&mut ws, true, "LAN A", &["192.168.10.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_some()
    }));
    let old_stream = open_scripted_stream(&mut ws, &hub, "192.168.10.10", 80);
    let old_id = old_stream.stream_id();

    // The same session replaces its share. The hub closes the old stream.
    send_offer(&mut ws, true, "LAN A", &["192.168.10.0/24", "10.0.0.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_some_and(|s| s.cidrs.len() == 2)
    }));

    let mut new_stream = open_scripted_stream(&mut ws, &hub, "10.0.0.5", 80);
    let new_id = new_stream.stream_id();
    assert!(
        new_id > old_id,
        "stream id {new_id} must be above the earlier id {old_id}"
    );

    // Frames that the device sent for the old stream before it read the close.
    assert!(send_payload(
        &mut ws,
        EnvelopePayload::NetworkStreamData(NetworkStreamData {
            stream_id: old_id,
            data: b"stale".to_vec(),
        }),
    ));
    assert!(send_payload(
        &mut ws,
        EnvelopePayload::NetworkStreamClose(NetworkStreamClose { stream_id: old_id }),
    ));
    assert!(send_payload(
        &mut ws,
        EnvelopePayload::NetworkStreamData(NetworkStreamData {
            stream_id: new_id,
            data: b"fresh".to_vec(),
        }),
    ));
    let mut buf = [0u8; 5];
    new_stream.read_exact(&mut buf).expect("the new stream stays open");
    assert_eq!(&buf, b"fresh");
    assert_eq!(hub.network_share_status().expect("status").open_streams, 1);
}

fn recv_stream_bytes_without_close(ws: &mut WebSocket<TcpStream>, stream_id: u64, expected_len: usize) -> Vec<u8> {
    let mut received = Vec::with_capacity(expected_len);
    let deadline = Instant::now() + Duration::from_secs(5);
    while received.len() < expected_len && Instant::now() < deadline {
        if let Some(payload) = recv_until(ws, Duration::from_secs(2), |p| {
            matches!(p, EnvelopePayload::NetworkStreamData(d) if d.stream_id == stream_id)
                || matches!(p, EnvelopePayload::NetworkStreamClose(c) if c.stream_id == stream_id)
        }) {
            match payload {
                EnvelopePayload::NetworkStreamData(d) => received.extend_from_slice(&d.data),
                EnvelopePayload::NetworkStreamClose(_) => {
                    panic!("half-close must not send NetworkStreamClose for stream {stream_id}");
                }
                _ => {}
            }
        }
    }
    received
}

#[test]
fn sync_network_share_half_close_drains_and_receives_reply() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let (mut ws, _) = pair_and_connect(
        &hub,
        DeviceRole::Full,
        "dev-half-close",
        "Half Close Device",
        vec![CAPABILITY_NETWORK_SHARE_V1.into()],
    );
    send_offer(&mut ws, true, "Half Close LAN", &["192.168.10.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.network_share_status().is_some()
    }));

    // Stream 1: write request, immediately half-close, receive full request at device without
    // premature NetworkStreamClose, then receive response and EOF from device.
    let mut stream1 = open_scripted_stream(&mut ws, &hub, "192.168.10.20", 80);
    let sid1 = stream1.stream_id();
    let request = b"GET / HTTP/1.0\r\n\r\n";
    stream1.write_all(request).expect("write request");
    stream1.shutdown_write();
    let write_after = stream1
        .write(b"late")
        .expect_err("write after shutdown_write must fail");
    assert_eq!(write_after.kind(), ErrorKind::BrokenPipe);

    let received_req = recv_stream_bytes_without_close(&mut ws, sid1, request.len());
    assert_eq!(received_req, request);

    // Confirm no NetworkStreamClose arrives after the drain completes (barrier via Ping/Pong).
    assert!(send_payload(
        &mut ws,
        EnvelopePayload::Ping(Ping {
            seq: 501,
            sent_at_ms: 501,
            node_health: None,
        }),
    ));
    let mut saw_close_after_drain = false;
    let pong = recv_until(&mut ws, Duration::from_secs(5), |p| match p {
        EnvelopePayload::NetworkStreamClose(c) if c.stream_id == sid1 => {
            saw_close_after_drain = true;
            false
        }
        EnvelopePayload::Pong(p) if p.seq == 501 => true,
        _ => false,
    });
    assert!(matches!(pong, Some(EnvelopePayload::Pong(_))));
    assert!(
        !saw_close_after_drain,
        "hub must not close stream after drain while a handle is still reading"
    );

    let response = b"HTTP/1.0 200 OK\r\n\r\nhalf-close-reply";
    assert!(send_payload(
        &mut ws,
        EnvelopePayload::NetworkStreamData(NetworkStreamData {
            stream_id: sid1,
            data: response.to_vec(),
        }),
    ));
    assert!(send_payload(
        &mut ws,
        EnvelopePayload::NetworkStreamClose(NetworkStreamClose { stream_id: sid1 }),
    ));

    let mut got_response = Vec::new();
    stream1.read_to_end(&mut got_response).expect("read response to EOF");
    assert_eq!(got_response, response);

    // Stream 2: full close after write shutdown still sends NetworkStreamClose.
    let mut stream2 = open_scripted_stream(&mut ws, &hub, "192.168.10.21", 80);
    let sid2 = stream2.stream_id();
    stream2.write_all(b"probe").expect("write probe");
    stream2.shutdown_write();
    let got_probe = recv_until(
        &mut ws,
        Duration::from_secs(5),
        |p| matches!(p, EnvelopePayload::NetworkStreamData(d) if d.stream_id == sid2),
    );
    assert!(matches!(got_probe, Some(EnvelopePayload::NetworkStreamData(d)) if d.data == b"probe"));

    stream2.close();
    let closed = recv_until(
        &mut ws,
        Duration::from_secs(5),
        |p| matches!(p, EnvelopePayload::NetworkStreamClose(c) if c.stream_id == sid2),
    );
    assert!(
        closed.is_some(),
        "full close after shutdown_write must send NetworkStreamClose"
    );
}
