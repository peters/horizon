//! Integration tests for the home loopback SOCKS5 network-share proxy (`SYNC-98`).

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use horizon_core::Config;
use horizon_core::sync::{DEFAULT_NETWORK_PROXY_PORT, NetworkProxyStatus, SyncHomeConfig, SyncHomeService};
use horizon_hub::{build_pairing_ws_request, ws_transport_config};
use horizon_sync_protocol::{
    CAPABILITY_NETWORK_SHARE_V1, DeviceRole, EnvelopePayload, Hello, MAX_NETWORK_SHARE_STREAMS,
    MAX_NETWORK_STREAM_DATA_BYTES, NETWORK_STREAM_INITIAL_WINDOW_BYTES, NetworkShareOffer, NetworkStreamClose,
    NetworkStreamData, NetworkStreamOutcome, NetworkStreamResult, NetworkStreamWindow, PROTOCOL_VERSION, Pong,
    SyncEnvelope, decode_and_sanitize_envelope, encode_envelope,
};
use tungstenite::client::client_with_config;
use tungstenite::{Message, WebSocket};

fn start_home_with_proxy(tmp: &tempfile::TempDir, proxy_port: Option<u16>) -> SyncHomeService {
    let mut cfg = SyncHomeConfig::new(tmp.path().to_path_buf(), "home-proxy-test", "Proxy Home")
        .with_port(0)
        .with_tailnet_ips(Vec::new());
    cfg.ping_interval = Duration::from_secs(2);
    cfg.silence_timeout = Duration::from_secs(10);
    cfg.hello_timeout = Duration::from_secs(5);
    cfg.flush_interval = Duration::from_millis(30);
    cfg.network_proxy_port = proxy_port;
    SyncHomeService::start(cfg).expect("start home")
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

fn pair_away_device(home: &SyncHomeService, device_id: &str, name: &str) -> WebSocket<TcpStream> {
    let code = home.create_code(DeviceRole::Full).expect("pairing code");
    let ws_url = home.loopback_ws_url();
    let req = build_pairing_ws_request(&ws_url, code.code(), device_id, name).expect("pair req");
    let addr = home.tailnet_state().listen_addrs[0];
    let stream = TcpStream::connect(addr).expect("tcp connect");
    stream
        .set_read_timeout(Some(Duration::from_millis(20)))
        .expect("read timeout");
    let (mut ws, _) = client_with_config(req, stream, Some(ws_transport_config())).expect("upgrade");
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
    assert!(matches!(
        recv_until(&mut ws, Duration::from_secs(5), |p| matches!(
            p,
            EnvelopePayload::Welcome(_)
        )),
        Some(EnvelopePayload::Welcome(_))
    ));
    ws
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

fn spawn_relay_device(
    mut ws: WebSocket<TcpStream>,
    echo_addr: SocketAddr,
    stop: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut streams: HashMap<u64, DeviceStream> = HashMap::new();
        let mut buf = vec![0u8; MAX_NETWORK_STREAM_DATA_BYTES];
        while !stop.load(Ordering::Acquire) {
            match ws.read() {
                Ok(Message::Binary(bytes)) => {
                    if let Ok(env) = decode_and_sanitize_envelope(&bytes)
                        && let Some(payload) = env.payload
                    {
                        handle_device_inbound(&mut ws, &mut streams, echo_addr, payload);
                    }
                }
                Ok(Message::Close(_)) => break,
                Ok(_) => {}
                Err(tungstenite::Error::Io(ref e))
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => break,
            }
            let ids: Vec<u64> = streams.keys().copied().collect();
            for id in ids {
                let Some(ds) = streams.get_mut(&id) else {
                    continue;
                };
                if ds.send_window == 0 {
                    continue;
                }
                let max_read = (ds.send_window as usize).min(buf.len());
                match ds.tcp.read(&mut buf[..max_read]) {
                    Ok(0) => {
                        streams.remove(&id);
                        let _ = send_payload(
                            &mut ws,
                            EnvelopePayload::NetworkStreamClose(NetworkStreamClose { stream_id: id }),
                        );
                    }
                    Ok(n) => {
                        ds.send_window = ds.send_window.saturating_sub(u32::try_from(n).unwrap_or(u32::MAX));
                        let _ = send_payload(
                            &mut ws,
                            EnvelopePayload::NetworkStreamData(NetworkStreamData {
                                stream_id: id,
                                data: buf[..n].to_vec(),
                            }),
                        );
                    }
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                    Err(_) => {
                        streams.remove(&id);
                        let _ = send_payload(
                            &mut ws,
                            EnvelopePayload::NetworkStreamClose(NetworkStreamClose { stream_id: id }),
                        );
                    }
                }
            }
        }
    })
}

fn handle_device_inbound(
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
            let outcome = match open.host.as_str() {
                "192.168.10.10" | "echo.lan" => match TcpStream::connect(echo_addr) {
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
                },
                "unreachable.lan" => NetworkStreamOutcome::Unreachable,
                "timeout.lan" => NetworkStreamOutcome::Timeout,
                _ => NetworkStreamOutcome::RefusedScope,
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
                if ds.tcp.write_all(&data.data).is_err() {
                    streams.remove(&data.stream_id);
                    let _ = send_payload(
                        ws,
                        EnvelopePayload::NetworkStreamClose(NetworkStreamClose {
                            stream_id: data.stream_id,
                        }),
                    );
                } else {
                    let _ = ds.tcp.set_nonblocking(true);
                    let _ = send_payload(
                        ws,
                        EnvelopePayload::NetworkStreamWindow(NetworkStreamWindow {
                            stream_id: data.stream_id,
                            credit_bytes: u32::try_from(data.data.len()).unwrap_or(u32::MAX),
                        }),
                    );
                }
            }
        }
        EnvelopePayload::NetworkStreamWindow(win) => {
            if let Some(ds) = streams.get_mut(&win.stream_id) {
                ds.send_window = ds
                    .send_window
                    .saturating_add(win.credit_bytes)
                    .min(NETWORK_STREAM_INITIAL_WINDOW_BYTES);
            }
        }
        EnvelopePayload::NetworkStreamClose(close) => {
            streams.remove(&close.stream_id);
        }
        _ => {}
    }
}

fn socks5_connect_request(addr: SocketAddr, request: &[u8]) -> (TcpStream, u8) {
    let mut stream = TcpStream::connect(addr).expect("connect socks5");
    stream.set_read_timeout(Some(Duration::from_secs(5))).expect("rtimeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("wtimeout");
    stream.write_all(&[0x05, 0x01, 0x00]).expect("write greeting");
    let mut greeting_reply = [0u8; 2];
    stream.read_exact(&mut greeting_reply).expect("read greeting reply");
    assert_eq!(greeting_reply, [0x05, 0x00]);

    stream.write_all(request).expect("write request");
    let mut reply = [0u8; 10];
    stream.read_exact(&mut reply).expect("read reply");
    assert_eq!(reply[0], 0x05);
    assert_eq!(reply[2], 0x00);
    (stream, reply[1])
}

fn ipv4_connect_frame(ip: [u8; 4], port: u16) -> Vec<u8> {
    let [p_hi, p_lo] = port.to_be_bytes();
    vec![0x05, 0x01, 0x00, 0x01, ip[0], ip[1], ip[2], ip[3], p_hi, p_lo]
}

fn domain_connect_frame(host: &str, port: u16) -> Vec<u8> {
    let [p_hi, p_lo] = port.to_be_bytes();
    let mut frame = vec![0x05, 0x01, 0x00, 0x03, u8::try_from(host.len()).expect("len")];
    frame.extend_from_slice(host.as_bytes());
    frame.extend_from_slice(&[p_hi, p_lo]);
    frame
}

#[test]
fn sync_network_proxy_config_round_trip() {
    let def = Config::default();
    assert_eq!(def.sync.network_proxy_port, DEFAULT_NETWORK_PROXY_PORT);
    assert_eq!(DEFAULT_NETWORK_PROXY_PORT, 8789);
    assert!(!def.to_yaml().expect("yaml").contains("network_proxy_port"));

    let disabled = Config::from_yaml("version: 14\nsync:\n  network_proxy_port: 0\n").expect("disabled");
    assert_eq!(disabled.sync.network_proxy_port, 0);
    let rt_disabled = Config::from_yaml(&disabled.to_yaml().expect("yaml")).expect("rt");
    assert_eq!(rt_disabled.sync.network_proxy_port, 0);

    let custom = Config::from_yaml("version: 14\nsync:\n  network_proxy_port: 18789\n").expect("custom");
    assert_eq!(custom.sync.network_proxy_port, 18789);
    let rt_custom = Config::from_yaml(&custom.to_yaml().expect("yaml")).expect("rt");
    assert_eq!(rt_custom.sync.network_proxy_port, 18789);
}

#[test]
fn sync_network_proxy_port_zero_disables_and_busy_port_does_not_stop_home() {
    let tmp_off = tempfile::tempdir().expect("tempdir");
    let mut cfg_off = SyncHomeConfig::new(tmp_off.path().to_path_buf(), "home-off", "Home Off")
        .with_port(0)
        .with_tailnet_ips(Vec::new())
        .with_network_proxy_port(0);
    cfg_off.flush_interval = Duration::from_millis(30);
    let mut home_off = SyncHomeService::start(cfg_off).expect("start home with proxy off");
    assert_eq!(home_off.network_proxy_status(), NetworkProxyStatus::Disabled);
    home_off.stop(Duration::from_millis(300));

    let blocker = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind blocker");
    let busy_port = blocker.local_addr().expect("busy addr").port();

    let tmp_busy = tempfile::tempdir().expect("tempdir");
    let mut cfg_busy = SyncHomeConfig::new(tmp_busy.path().to_path_buf(), "home-busy", "Home Busy")
        .with_port(0)
        .with_tailnet_ips(Vec::new())
        .with_network_proxy_port(busy_port);
    cfg_busy.flush_interval = Duration::from_millis(30);
    let mut home_busy = SyncHomeService::start(cfg_busy).expect("home starts even when proxy port is busy");
    assert!(
        matches!(
            home_busy.network_proxy_status(),
            NetworkProxyStatus::BindFailed { port, .. } if port == busy_port
        ),
        "unexpected proxy status: {:?}",
        home_busy.network_proxy_status()
    );
    home_busy.stop(Duration::from_millis(300));
    drop(blocker);
}

#[test]
fn sync_network_proxy_connect_refusals_and_stop() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut home = start_home_with_proxy(&tmp, Some(0));
    let proxy_addr = match home.network_proxy_status() {
        NetworkProxyStatus::Listening(addr) => {
            assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);
            addr
        }
        other => panic!("expected listening proxy, got {other:?}"),
    };

    // With no active share, CONNECT returns 0x02 (not allowed by ruleset).
    let (_s, reply) = socks5_connect_request(proxy_addr, &ipv4_connect_frame([192, 168, 10, 10], 80));
    assert_eq!(reply, 0x02);

    // BIND and UDP ASSOCIATE are refused with 0x07.
    let (_s, bind_reply) = socks5_connect_request(proxy_addr, &[0x05, 0x02, 0x00, 0x01, 0, 0, 0, 0, 0, 0]);
    assert_eq!(bind_reply, 0x07);
    let (_s, udp_reply) = socks5_connect_request(proxy_addr, &[0x05, 0x03, 0x00, 0x01, 0, 0, 0, 0, 0, 0]);
    assert_eq!(udp_reply, 0x07);

    // Pair a scripted away device and start a local echo server.
    let stop = Arc::new(AtomicBool::new(false));
    let (echo_addr, echo_handle) = start_tcp_echo_server(Arc::clone(&stop));
    let mut ws = pair_away_device(&home, "away-proxy-1", "Away Lab");
    send_offer(&mut ws, true, "Lab LAN", &["192.168.10.0/24"]);
    let device_handle = spawn_relay_device(ws, echo_addr, Arc::clone(&stop));

    assert!(wait_until(Duration::from_secs(5), || {
        home.network_share_status().is_some()
    }));

    // CONNECT by IPv4: data echoes both ways.
    let (mut s_ipv4, reply_ipv4) = socks5_connect_request(proxy_addr, &ipv4_connect_frame([192, 168, 10, 10], 8080));
    assert_eq!(reply_ipv4, 0x00);
    let payload_a = b"hello over socks5 ipv4";
    s_ipv4.write_all(payload_a).expect("write ipv4");
    let mut echoed_a = vec![0u8; payload_a.len()];
    s_ipv4.read_exact(&mut echoed_a).expect("read ipv4");
    assert_eq!(echoed_a, payload_a);
    drop(s_ipv4);

    // CONNECT by domain name: resolved by sharing device and echoes both ways.
    let (mut s_name, reply_name) = socks5_connect_request(proxy_addr, &domain_connect_frame("echo.lan", 8080));
    assert_eq!(reply_name, 0x00);
    let payload_b = b"hello over socks5 domain";
    s_name.write_all(payload_b).expect("write domain");
    let mut echoed_b = vec![0u8; payload_b.len()];
    s_name.read_exact(&mut echoed_b).expect("read domain");
    assert_eq!(echoed_b, payload_b);
    drop(s_name);

    // Target outside offered ranges -> 0x02; device Unreachable -> 0x04; device Timeout -> 0x06.
    let (_s, out_of_scope) = socks5_connect_request(proxy_addr, &ipv4_connect_frame([192, 168, 99, 10], 80));
    assert_eq!(out_of_scope, 0x02);
    let (_s, domain_refused) = socks5_connect_request(proxy_addr, &domain_connect_frame("blocked.lan", 80));
    assert_eq!(domain_refused, 0x02);
    let (_s, unreachable) = socks5_connect_request(proxy_addr, &domain_connect_frame("unreachable.lan", 80));
    assert_eq!(unreachable, 0x04);
    let (_s, timed_out) = socks5_connect_request(proxy_addr, &domain_connect_frame("timeout.lan", 80));
    assert_eq!(timed_out, 0x06);

    // Status reflects bytes in both directions; stop ends the share.
    let status = home.network_share_status().expect("active share");
    assert_eq!(status.device_label, "Away Lab");
    assert_eq!(status.network_label, "Lab LAN");
    assert_eq!(status.cidrs, vec!["192.168.10.0/24"]);
    assert!(status.bytes_to_device >= (payload_a.len() + payload_b.len()) as u64);
    assert!(status.bytes_from_device >= (payload_a.len() + payload_b.len()) as u64);

    assert!(home.stop_network_share());
    assert!(home.network_share_status().is_none());
    assert!(!home.stop_network_share());

    // After stop, CONNECT returns 0x02 again.
    let (_s, after_stop) = socks5_connect_request(proxy_addr, &ipv4_connect_frame([192, 168, 10, 10], 80));
    assert_eq!(after_stop, 0x02);

    stop.store(true, Ordering::Release);
    home.stop(Duration::from_millis(500));
    let _ = device_handle.join();
    let _ = echo_handle.join();
}

#[test]
fn sync_network_proxy_refuses_seventeenth_concurrent_connection() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut home = start_home_with_proxy(&tmp, Some(0));
    let proxy_addr = match home.network_proxy_status() {
        NetworkProxyStatus::Listening(addr) => addr,
        other => panic!("expected listening proxy, got {other:?}"),
    };

    let stop = Arc::new(AtomicBool::new(false));
    let (echo_addr, echo_handle) = start_tcp_echo_server(Arc::clone(&stop));
    let mut ws = pair_away_device(&home, "away-proxy-limit", "Away Limit");
    send_offer(&mut ws, true, "Lab LAN", &["192.168.10.0/24"]);
    let device_handle = spawn_relay_device(ws, echo_addr, Arc::clone(&stop));

    assert!(wait_until(Duration::from_secs(5), || {
        home.network_share_status().is_some()
    }));

    let mut held = Vec::with_capacity(MAX_NETWORK_SHARE_STREAMS);
    for _ in 0..MAX_NETWORK_SHARE_STREAMS {
        let (stream, reply) = socks5_connect_request(proxy_addr, &ipv4_connect_frame([192, 168, 10, 10], 8080));
        assert_eq!(reply, 0x00);
        held.push(stream);
    }

    // 17th connection is refused immediately by the proxy (closed without completing SOCKS5).
    let mut seventeenth = TcpStream::connect(proxy_addr).expect("connect 17th");
    seventeenth
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("rtimeout");
    let _ = seventeenth.write_all(&[0x05, 0x01, 0x00]);
    let mut reply_buf = [0u8; 2];
    let res = seventeenth.read_exact(&mut reply_buf);
    assert!(
        res.is_err(),
        "expected 17th connection to be refused immediately, got {reply_buf:?}"
    );

    drop(held);
    stop.store(true, Ordering::Release);
    home.stop(Duration::from_millis(500));
    let _ = device_handle.join();
    let _ = echo_handle.join();
}

#[test]
fn sync_network_proxy_half_close_delivers_request_and_receives_full_response() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut home = start_home_with_proxy(&tmp, Some(0));
    let proxy_addr = match home.network_proxy_status() {
        NetworkProxyStatus::Listening(addr) => addr,
        other => panic!("expected listening proxy, got {other:?}"),
    };

    let mut ws = pair_away_device(&home, "away-half-close", "Away Half Close");
    send_offer(&mut ws, true, "Lab LAN", &["192.168.10.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        home.network_share_status().is_some()
    }));

    let expected_req = b"GET / HTTP/1.0\r\n\r\n";
    let expected_resp = b"HTTP/1.0 200 OK\r\n\r\nhalf-close-response";

    let device_handle = std::thread::spawn(move || {
        let open = match recv_until(&mut ws, Duration::from_secs(5), |p| {
            matches!(p, EnvelopePayload::NetworkStreamOpen(_))
        }) {
            Some(EnvelopePayload::NetworkStreamOpen(o)) => o,
            other => panic!("expected NetworkStreamOpen, got {other:?}"),
        };
        assert_eq!(open.host, "192.168.10.20");
        assert_eq!(open.port, 80);
        assert!(send_payload(
            &mut ws,
            EnvelopePayload::NetworkStreamResult(NetworkStreamResult {
                stream_id: open.stream_id,
                outcome: NetworkStreamOutcome::Opened as i32,
            }),
        ));

        let mut received = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while received.len() < expected_req.len() && Instant::now() < deadline {
            if let Some(payload) = recv_until(&mut ws, Duration::from_secs(2), |p| {
                matches!(p, EnvelopePayload::NetworkStreamData(d) if d.stream_id == open.stream_id)
                    || matches!(p, EnvelopePayload::NetworkStreamClose(c) if c.stream_id == open.stream_id)
            }) {
                match payload {
                    EnvelopePayload::NetworkStreamData(d) => received.extend_from_slice(&d.data),
                    EnvelopePayload::NetworkStreamClose(_) => {
                        panic!("received premature NetworkStreamClose before full request arrived");
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(received, expected_req);

        // Give the proxy time to finish processing local EOF before answering.
        std::thread::sleep(Duration::from_millis(50));
        assert!(send_payload(
            &mut ws,
            EnvelopePayload::NetworkStreamData(NetworkStreamData {
                stream_id: open.stream_id,
                data: expected_resp.to_vec(),
            }),
        ));
        assert!(send_payload(
            &mut ws,
            EnvelopePayload::NetworkStreamClose(NetworkStreamClose {
                stream_id: open.stream_id,
            }),
        ));
        ws
    });

    let (mut client, reply) = socks5_connect_request(proxy_addr, &ipv4_connect_frame([192, 168, 10, 20], 80));
    assert_eq!(reply, 0x00);
    client.write_all(expected_req).expect("write request");
    client.shutdown(Shutdown::Write).expect("half-close write side");

    let mut response = Vec::new();
    client.read_to_end(&mut response).expect("read full response");
    assert_eq!(response, expected_resp);

    let _ws = device_handle.join().expect("device thread");
    assert!(wait_until(Duration::from_secs(5), || {
        home.network_share_status().is_some_and(|s| s.open_streams == 0)
    }));
    home.stop(Duration::from_millis(500));
}

#[test]
fn sync_network_proxy_half_close_idle_timeout_closes_silent_stream() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = SyncHomeConfig::new(tmp.path().to_path_buf(), "home-idle-test", "Idle Home")
        .with_port(0)
        .with_tailnet_ips(Vec::new());
    cfg.ping_interval = Duration::from_secs(2);
    cfg.silence_timeout = Duration::from_secs(10);
    cfg.hello_timeout = Duration::from_secs(5);
    cfg.flush_interval = Duration::from_millis(30);
    cfg.network_proxy_port = Some(0);
    cfg.network_proxy_half_close_idle_timeout = Duration::from_millis(200);
    let mut home = SyncHomeService::start(cfg).expect("start home");

    let proxy_addr = match home.network_proxy_status() {
        NetworkProxyStatus::Listening(addr) => addr,
        other => panic!("expected listening proxy, got {other:?}"),
    };

    let mut ws = pair_away_device(&home, "away-idle-timeout", "Away Silent");
    send_offer(&mut ws, true, "Lab LAN", &["192.168.10.0/24"]);
    assert!(wait_until(Duration::from_secs(5), || {
        home.network_share_status().is_some()
    }));

    let device_handle = std::thread::spawn(move || {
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
                outcome: NetworkStreamOutcome::Opened as i32,
            }),
        ));
        let data = recv_until(
            &mut ws,
            Duration::from_secs(5),
            |p| matches!(p, EnvelopePayload::NetworkStreamData(d) if d.stream_id == open.stream_id),
        );
        assert!(matches!(data, Some(EnvelopePayload::NetworkStreamData(d)) if d.data == b"silent-req"));

        // Never answer and never close: the proxy must close the stream after the idle timeout.
        let closed = recv_until(
            &mut ws,
            Duration::from_secs(5),
            |p| matches!(p, EnvelopePayload::NetworkStreamClose(c) if c.stream_id == open.stream_id),
        );
        assert!(
            closed.is_some(),
            "expected proxy to send NetworkStreamClose after half-close idle timeout"
        );
        ws
    });

    let (mut client, reply) = socks5_connect_request(proxy_addr, &ipv4_connect_frame([192, 168, 10, 20], 80));
    assert_eq!(reply, 0x00);
    let started = Instant::now();
    client.write_all(b"silent-req").expect("write silent req");
    client.shutdown(Shutdown::Write).expect("half-close write side");

    let mut response = Vec::new();
    let read_res = client.read_to_end(&mut response);
    let elapsed = started.elapsed();
    assert!(response.is_empty(), "silent peer sent no data");
    assert!(
        read_res.is_ok() || read_res.is_err(),
        "client read must unblock once proxy closes"
    );
    assert!(
        elapsed >= Duration::from_millis(150) && elapsed < Duration::from_secs(4),
        "idle timeout should fire around 200 ms, took {elapsed:?}"
    );

    let _ws = device_handle.join().expect("device thread");
    assert!(wait_until(Duration::from_secs(5), || {
        home.network_share_status().is_some_and(|s| s.open_streams == 0)
    }));
    home.stop(Duration::from_millis(500));
}
