use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, build_bearer_ws_request, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_PANEL_FILE_FETCH_TEXT_V1, CAPABILITY_PANEL_FILE_FETCH_V1, CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1,
    DeviceRole, EnvelopePayload, Hello, MAX_PANEL_FILE_CHUNK_BYTES, PANEL_FILE_MEDIA_MP4, PANEL_FILE_MEDIA_PNG,
    PANEL_FILE_MEDIA_TEXT, PROTOCOL_VERSION, PanelFileChunk, PanelFileChunkAck, PanelFileOutcome, PanelFileRequest,
    Pong, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope,
};
use tempfile::TempDir;
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

type ClientWs = WebSocket<MaybeTlsStream<TcpStream>>;

fn send_payload(ws: &mut ClientWs, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

fn connect_client(addr: SocketAddr, token: &str, hello: Hello) -> (ClientWs, Vec<String>) {
    let req = build_bearer_ws_request(&format!("ws://{addr}/sync"), token).expect("req");
    let (mut ws, _) = tungstenite::connect(req).expect("connect");
    if let MaybeTlsStream::Plain(s) = ws.get_ref() {
        let _ = s.set_read_timeout(Some(Duration::from_millis(20)));
    }
    send_payload(&mut ws, EnvelopePayload::Hello(hello));
    let Some(EnvelopePayload::Welcome(w)) = recv_until(&mut ws, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::Welcome(_))
    }) else {
        panic!("expected Welcome");
    };
    (ws, w.capabilities)
}

fn recv_until<F>(ws: &mut ClientWs, timeout: Duration, mut pred: F) -> Option<EnvelopePayload>
where
    F: FnMut(&EnvelopePayload) -> bool,
{
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        match ws.read() {
            Ok(Message::Binary(b)) => {
                let Ok(env) = decode_and_sanitize_envelope(&b) else {
                    continue;
                };
                let Some(payload) = env.payload else { continue };
                if let EnvelopePayload::Ping(p) = &payload {
                    send_payload(
                        ws,
                        EnvelopePayload::Pong(Pong {
                            seq: p.seq,
                            sent_at_ms: p.sent_at_ms,
                            node_health: Vec::new(),
                        }),
                    );
                    continue;
                }
                if pred(&payload) {
                    return Some(payload);
                }
            }
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            _ => return None,
        }
    }
    None
}

fn mk_hello(device_id: &str, node_id: &str, role: DeviceRole, with_file_cap: bool) -> Hello {
    let mut caps = vec!["line_log_v2".into()];
    if with_file_cap {
        caps.push(CAPABILITY_PANEL_FILE_FETCH_V1.into());
    }
    Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: device_id.into(),
        node_id: node_id.into(),
        display_name: device_id.into(),
        color_idx: 0,
        role: role as i32,
        capabilities: caps,
        known_store_id: String::new(),
        ..Default::default()
    }
}

fn issue_tok(hub: &horizon_hub::HubHandle, id: &str, name: &str, role: DeviceRole, node: &str) -> String {
    hub.with_store(|s| {
        s.issue_device(id, name, role, node, unix_now_ms())
            .expect("issue")
            .bearer_token
            .to_string()
    })
}

fn sqlite_footprint_bytes(db_path: &Path) -> u64 {
    let mut total = std::fs::metadata(db_path).map_or(0, |m| m.len());
    for ext in ["-wal", "-shm"] {
        let mut p = db_path.as_os_str().to_os_string();
        p.push(ext);
        total = total.saturating_add(std::fs::metadata(p).map_or(0, |m| m.len()));
    }
    total
}

fn recv_chunk(ws: &mut ClientWs, timeout: Duration) -> PanelFileChunk {
    let Some(EnvelopePayload::PanelFileChunk(chunk)) =
        recv_until(ws, timeout, |p| matches!(p, EnvelopePayload::PanelFileChunk(_)))
    else {
        panic!("expected PanelFileChunk");
    };
    chunk
}

fn send_file_req(ws: &mut ClientWs, node_id: &str, panel_id: &str, request_id: u64, path: &str) {
    send_payload(
        ws,
        EnvelopePayload::PanelFileRequest(PanelFileRequest {
            node_id: node_id.into(),
            panel_id: panel_id.into(),
            request_id,
            path: path.into(),
        }),
    );
}

fn assert_no_file_req(ws: &mut ClientWs) {
    assert!(
        recv_until(ws, Duration::from_millis(120), |p| {
            matches!(p, EnvelopePayload::PanelFileRequest(_))
        })
        .is_none()
    );
}

fn relay_two_chunk_png(ws_node: &mut ClientWs, ws_full: &mut ClientWs, relayed_req_id: u64) {
    let mut chunk0_data = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk0_data.resize(MAX_PANEL_FILE_CHUNK_BYTES, b'X');
    let chunk1_data = vec![b'Y'; 1_024];
    let total_size = (chunk0_data.len() + chunk1_data.len()) as u64;

    send_payload(
        ws_node,
        EnvelopePayload::PanelFileChunk(PanelFileChunk {
            node_id: "home-a".into(),
            panel_id: "p-1".into(),
            request_id: relayed_req_id,
            seq: 0,
            data: chunk0_data.clone(),
            last: false,
            total_size,
            media_type: PANEL_FILE_MEDIA_PNG.into(),
            outcome: PanelFileOutcome::Ok as i32,
            detail: String::new(),
            file_name: String::new(),
        }),
    );
    let got0 = recv_chunk(ws_full, Duration::from_secs(2));
    assert_eq!((got0.request_id, got0.seq, got0.last), (42, 0, false));
    assert_eq!(got0.data, chunk0_data);

    send_payload(
        ws_full,
        EnvelopePayload::PanelFileChunkAck(PanelFileChunkAck {
            node_id: "home-a".into(),
            panel_id: "p-1".into(),
            request_id: 42,
            seq: 0,
        }),
    );
    let Some(EnvelopePayload::PanelFileChunkAck(relayed_ack)) = recv_until(ws_node, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::PanelFileChunkAck(_))
    }) else {
        panic!("expected PanelFileChunkAck at node");
    };
    assert_eq!((relayed_ack.request_id, relayed_ack.seq), (relayed_req_id, 0));

    send_payload(
        ws_node,
        EnvelopePayload::PanelFileChunk(PanelFileChunk {
            node_id: "home-a".into(),
            panel_id: "p-1".into(),
            request_id: relayed_req_id,
            seq: 1,
            data: chunk1_data.clone(),
            last: true,
            total_size,
            media_type: PANEL_FILE_MEDIA_PNG.into(),
            outcome: PanelFileOutcome::Ok as i32,
            detail: String::new(),
            file_name: String::new(),
        }),
    );
    let got1 = recv_chunk(ws_full, Duration::from_secs(2));
    assert_eq!((got1.request_id, got1.seq, got1.last), (42, 1, true));
    assert_eq!(got1.data, chunk1_data);
}

#[test]
fn hub_relays_full_access_chunks_with_backpressure_and_refuses_view_and_approve_and_revoked() {
    let tmp = TempDir::new().expect("tmp");
    let db_path = tmp.path().join("hub.sqlite");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), db_path.clone());
    cfg.flush_interval = Duration::from_millis(30);
    let hub = start_hub(&cfg).expect("hub");

    let tok_node = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "home-a");
    let tok_full = issue_tok(&hub, "dev-full", "Full Away", DeviceRole::Full, "");
    let tok_view = issue_tok(&hub, "dev-view", "View Away", DeviceRole::ViewAndApprove, "");

    let (mut ws_node, caps) = connect_client(
        hub.local_addr(),
        &tok_node,
        mk_hello("dev-home", "home-a", DeviceRole::Full, true),
    );
    assert!(caps.iter().any(|c| c == CAPABILITY_PANEL_FILE_FETCH_V1));
    let (mut ws_full, _) = connect_client(
        hub.local_addr(),
        &tok_full,
        mk_hello("dev-full", "", DeviceRole::Full, true),
    );
    let (mut ws_view, _) = connect_client(
        hub.local_addr(),
        &tok_view,
        mk_hello("dev-view", "", DeviceRole::ViewAndApprove, true),
    );

    std::thread::sleep(Duration::from_millis(80));
    let db_before = sqlite_footprint_bytes(&db_path);

    // View-and-approve device gets a refusal; node receives nothing.
    send_file_req(&mut ws_view, "home-a", "p-1", 1, "/home/user/chart.png");
    let refused = recv_chunk(&mut ws_view, Duration::from_secs(2));
    assert_eq!(refused.outcome, PanelFileOutcome::Refused as i32);
    assert!(refused.last && refused.data.is_empty());
    assert_no_file_req(&mut ws_node);

    // Full-access device starts a 2-chunk PNG transfer; a concurrent second request is rate-limited.
    send_file_req(&mut ws_full, "home-a", "p-1", 42, "/home/user/chart.png");
    let Some(EnvelopePayload::PanelFileRequest(relayed_req)) = recv_until(&mut ws_node, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::PanelFileRequest(_))
    }) else {
        panic!("expected PanelFileRequest at node");
    };
    assert_eq!(relayed_req.path, "/home/user/chart.png");

    send_file_req(&mut ws_full, "home-a", "p-1", 43, "/home/user/other.png");
    let busy = recv_chunk(&mut ws_full, Duration::from_secs(2));
    assert_eq!(
        (busy.request_id, busy.outcome),
        (43, PanelFileOutcome::RateLimited as i32)
    );

    relay_two_chunk_png(&mut ws_node, &mut ws_full, relayed_req.request_id);
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(sqlite_footprint_bytes(&db_path), db_before);

    // Node returning PanelFileOutcome::Disabled is relayed unchanged and clears the active slot.
    send_file_req(&mut ws_full, "home-a", "p-1", 44, "/home/user/disabled.png");
    let Some(EnvelopePayload::PanelFileRequest(disabled_req)) = recv_until(&mut ws_node, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::PanelFileRequest(_))
    }) else {
        panic!("expected PanelFileRequest at node for disabled test");
    };
    send_payload(
        &mut ws_node,
        EnvelopePayload::PanelFileChunk(horizon_sync_protocol::panel_file_terminal_chunk(
            "home-a",
            "p-1",
            disabled_req.request_id,
            PanelFileOutcome::Disabled,
            "",
        )),
    );
    let got_disabled = recv_chunk(&mut ws_full, Duration::from_secs(2));
    assert_eq!(
        (got_disabled.request_id, got_disabled.outcome, got_disabled.last),
        (44, PanelFileOutcome::Disabled as i32, true)
    );
    assert!(got_disabled.data.is_empty() && got_disabled.detail.is_empty());

    // Revoking dev-full disconnects it and prevents further relays.
    assert!(hub.revoke_device("dev-full").expect("revoke"));
    let _ = ws_full.send(Message::Binary(
        encode_envelope(&SyncEnvelope {
            payload: Some(EnvelopePayload::PanelFileRequest(PanelFileRequest {
                node_id: "home-a".into(),
                panel_id: "p-1".into(),
                request_id: 99,
                path: "/home/user/chart.png".into(),
            })),
        })
        .expect("enc")
        .into(),
    ));
    assert!(
        recv_until(&mut ws_full, Duration::from_millis(400), |p| {
            matches!(p, EnvelopePayload::PanelFileChunk(_))
        })
        .is_none()
    );
    assert_no_file_req(&mut ws_node);
}

#[test]
fn hub_refuses_old_node_without_capability_and_enforces_rate_limit_and_timeout() {
    let tmp = TempDir::new().expect("tmp");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    cfg.flush_interval = Duration::from_millis(25);
    cfg.panel_file_timeout = Duration::from_millis(200);
    cfg.panel_file_rate_window = Duration::from_secs(30);
    cfg.panel_file_max_requests_per_window = 2;
    let hub = start_hub(&cfg).expect("hub");

    let tok_old = issue_tok(&hub, "dev-old", "Old Home", DeviceRole::Full, "old-node");
    let tok_new = issue_tok(&hub, "dev-new", "New Home", DeviceRole::Full, "new-node");
    let tok_away = issue_tok(&hub, "dev-away", "Away", DeviceRole::Full, "");

    let (mut ws_old, _) = connect_client(
        hub.local_addr(),
        &tok_old,
        mk_hello("dev-old", "old-node", DeviceRole::Full, false),
    );
    let (mut ws_new, _) = connect_client(
        hub.local_addr(),
        &tok_new,
        mk_hello("dev-new", "new-node", DeviceRole::Full, true),
    );
    let (mut ws_away, _) = connect_client(
        hub.local_addr(),
        &tok_away,
        mk_hello("dev-away", "", DeviceRole::Full, true),
    );

    // Request targeting an old node that did not declare panel-file-fetch-v1 returns Unavailable
    // and never forwards PanelFileRequest to the old node.
    send_payload(
        &mut ws_away,
        EnvelopePayload::PanelFileRequest(PanelFileRequest {
            node_id: "old-node".into(),
            panel_id: "p-1".into(),
            request_id: 1,
            path: "/home/user/a.png".into(),
        }),
    );
    let unavail = recv_chunk(&mut ws_away, Duration::from_secs(2));
    assert_eq!(unavail.outcome, PanelFileOutcome::Unavailable as i32);
    assert!(
        recv_until(&mut ws_old, Duration::from_millis(120), |p| {
            matches!(p, EnvelopePayload::PanelFileRequest(_))
        })
        .is_none()
    );

    // Request targeting a capable node that stalls times out via hub sweep.
    send_payload(
        &mut ws_away,
        EnvelopePayload::PanelFileRequest(PanelFileRequest {
            node_id: "new-node".into(),
            panel_id: "p-1".into(),
            request_id: 2,
            path: "/home/user/stalled.png".into(),
        }),
    );
    assert!(
        recv_until(&mut ws_new, Duration::from_secs(2), |p| {
            matches!(p, EnvelopePayload::PanelFileRequest(_))
        })
        .is_some()
    );
    let timed_out = recv_chunk(&mut ws_away, Duration::from_secs(2));
    assert_eq!(timed_out.request_id, 2);
    assert_eq!(timed_out.outcome, PanelFileOutcome::TimedOut as i32);

    // Third request in window (limit = 2) is rate-limited.
    send_payload(
        &mut ws_away,
        EnvelopePayload::PanelFileRequest(PanelFileRequest {
            node_id: "new-node".into(),
            panel_id: "p-1".into(),
            request_id: 3,
            path: "/home/user/rate-limited.png".into(),
        }),
    );
    let limited = recv_chunk(&mut ws_away, Duration::from_secs(2));
    assert_eq!(limited.request_id, 3);
    assert_eq!(limited.outcome, PanelFileOutcome::RateLimited as i32);
}

fn png_chunk(relayed_req_id: u64, seq: u32, data: Vec<u8>, last: bool, total_size: u64) -> PanelFileChunk {
    PanelFileChunk {
        node_id: "home-a".into(),
        panel_id: "p-1".into(),
        request_id: relayed_req_id,
        seq,
        data,
        last,
        total_size,
        media_type: PANEL_FILE_MEDIA_PNG.into(),
        outcome: PanelFileOutcome::Ok as i32,
        detail: String::new(),
        file_name: String::new(),
    }
}

fn next_relayed_request(ws_node: &mut ClientWs) -> PanelFileRequest {
    let Some(EnvelopePayload::PanelFileRequest(req)) = recv_until(ws_node, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::PanelFileRequest(_))
    }) else {
        panic!("expected PanelFileRequest at node");
    };
    req
}

#[test]
fn hub_ends_relay_on_wrong_content_and_cancels_relays_of_a_revoked_node_at_once() {
    let tmp = TempDir::new().expect("tmp");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    cfg.flush_interval = Duration::from_millis(30);
    let hub = start_hub(&cfg).expect("hub");
    let tok_node = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "home-a");
    let tok_full = issue_tok(&hub, "dev-full", "Full Away", DeviceRole::Full, "");
    let (mut ws_node, _) = connect_client(
        hub.local_addr(),
        &tok_node,
        mk_hello("dev-home", "home-a", DeviceRole::Full, true),
    );
    let (mut ws_full, _) = connect_client(
        hub.local_addr(),
        &tok_full,
        mk_hello("dev-full", "", DeviceRole::Full, true),
    );
    std::thread::sleep(Duration::from_millis(80));

    // Chunk 0 says PNG but its bytes are not a PNG: the hub refuses the frame, closes the node
    // connection, and the away device gets `Unavailable`.
    send_file_req(&mut ws_full, "home-a", "p-1", 7, "/home/user/fake.png");
    let req = next_relayed_request(&mut ws_node);
    send_payload(
        &mut ws_node,
        EnvelopePayload::PanelFileChunk(png_chunk(req.request_id, 0, b"<html>not a png".to_vec(), true, 15)),
    );
    let got = recv_chunk(&mut ws_full, Duration::from_secs(2));
    assert_eq!(
        (got.request_id, got.outcome, got.last),
        (7, PanelFileOutcome::Unavailable as i32, true)
    );
    assert_eq!(got.data, Vec::<u8>::new());
    let (mut ws_node, _) = connect_client(
        hub.local_addr(),
        &tok_node,
        mk_hello("dev-home", "home-a", DeviceRole::Full, true),
    );
    std::thread::sleep(Duration::from_millis(80));

    // A later chunk that changes the media type ends the relay; the node stays connected.
    send_file_req(&mut ws_full, "home-a", "p-1", 8, "/home/user/chart.png");
    let req = next_relayed_request(&mut ws_node);
    let mut first = b"\x89PNG\r\n\x1a\n".to_vec();
    first.resize(64, b'X');
    send_payload(
        &mut ws_node,
        EnvelopePayload::PanelFileChunk(png_chunk(req.request_id, 0, first.clone(), false, 128)),
    );
    let got = recv_chunk(&mut ws_full, Duration::from_secs(2));
    assert_eq!((got.request_id, got.seq), (8, 0));
    send_payload(
        &mut ws_full,
        EnvelopePayload::PanelFileChunkAck(PanelFileChunkAck {
            node_id: "home-a".into(),
            panel_id: "p-1".into(),
            request_id: 8,
            seq: 0,
        }),
    );
    let mut second = png_chunk(req.request_id, 1, vec![b'Y'; 64], true, 128);
    second.media_type = "image/jpeg".into();
    send_payload(&mut ws_node, EnvelopePayload::PanelFileChunk(second));
    let got = recv_chunk(&mut ws_full, Duration::from_secs(2));
    assert_eq!(
        (got.request_id, got.outcome, got.last),
        (8, PanelFileOutcome::Unavailable as i32, true)
    );
    assert_eq!(got.data, Vec::<u8>::new());

    // Revoking the home node in the middle of a transfer cancels the relay at once.
    send_file_req(&mut ws_full, "home-a", "p-1", 9, "/home/user/chart.png");
    let req = next_relayed_request(&mut ws_node);
    send_payload(
        &mut ws_node,
        EnvelopePayload::PanelFileChunk(png_chunk(req.request_id, 0, first, false, 128)),
    );
    let got = recv_chunk(&mut ws_full, Duration::from_secs(2));
    assert_eq!((got.request_id, got.seq, got.last), (9, 0, false));
    let revoked_at = Instant::now();
    assert!(hub.revoke_device("dev-home").expect("revoke"));
    let got = recv_chunk(&mut ws_full, Duration::from_secs(2));
    assert_eq!(
        (got.request_id, got.outcome, got.last),
        (9, PanelFileOutcome::Unavailable as i32, true)
    );
    assert!(revoked_at.elapsed() < Duration::from_secs(2));
}

fn connect_upload_any_peer(hub: &horizon_hub::HubHandle, dev_id: &str, node_id: &str, name: &str) -> ClientWs {
    use horizon_sync_protocol::{CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1};

    let tok = issue_tok(hub, dev_id, name, DeviceRole::Full, node_id);
    let mut hello = mk_hello(dev_id, node_id, DeviceRole::Full, true);
    hello.capabilities.push(CAPABILITY_PANEL_FILE_TRANSFER_V1.into());
    hello.capabilities.push(CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1.into());
    let (ws, caps) = connect_client(hub.local_addr(), &tok, hello);
    assert!(caps.iter().any(|c| c == CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1));
    ws
}

#[test]
fn hub_allows_long_active_upload_past_old_total_timeout_and_times_out_idle_upload() {
    use horizon_sync_protocol::{PANEL_FILE_MEDIA_OCTET_STREAM, PanelFileUploadReply};

    let tmp = TempDir::new().expect("tmp");
    let mut cfg = HubConfig::new(
        SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0)),
        tmp.path().join("hub.sqlite"),
    );
    cfg.panel_file_timeout = Duration::from_millis(600);
    let hub = start_hub(&cfg).expect("hub");
    let mut ws_node = connect_upload_any_peer(&hub, "dev-home", "home-a", "Home");
    let mut ws_away = connect_upload_any_peer(&hub, "dev-away", "", "Away");

    // 17 chunks spaced 150ms apart (~2550ms total > old 4 * 600ms = 2400ms total limit) stay open
    // even when a slow CI runner pauses for 300ms between chunks.
    let chunks: u32 = 17;
    let total_size = u64::from(chunks) * 16;
    let started = Instant::now();
    for seq in 0..chunks {
        let last = seq + 1 == chunks;
        send_payload(
            &mut ws_away,
            EnvelopePayload::PanelFileUpload(PanelFileChunk {
                node_id: "home-a".into(),
                panel_id: "p-1".into(),
                request_id: 1,
                seq,
                data: vec![0xAB; 16],
                last,
                total_size,
                media_type: PANEL_FILE_MEDIA_OCTET_STREAM.into(),
                outcome: PanelFileOutcome::Ok as i32,
                detail: String::new(),
                file_name: if seq == 0 { "clip.mp4".into() } else { String::new() },
            }),
        );
        let Some(EnvelopePayload::PanelFileUpload(relayed)) = recv_until(&mut ws_node, Duration::from_secs(2), |p| {
            matches!(p, EnvelopePayload::PanelFileUpload(_))
        }) else {
            panic!("expected relayed upload chunk {seq}");
        };
        assert_eq!(relayed.seq, seq);
        std::thread::sleep(Duration::from_millis(150));
        send_payload(
            &mut ws_node,
            EnvelopePayload::PanelFileUploadReply(PanelFileUploadReply {
                node_id: "home-a".into(),
                panel_id: "p-1".into(),
                request_id: relayed.request_id,
                seq,
                outcome: PanelFileOutcome::Ok as i32,
                saved_path: if last { "/tmp/saved.mp4".into() } else { String::new() },
            }),
        );
        let Some(EnvelopePayload::PanelFileUploadReply(reply)) =
            recv_until(&mut ws_away, Duration::from_secs(2), |p| {
                matches!(p, EnvelopePayload::PanelFileUploadReply(_))
            })
        else {
            panic!("expected upload reply {seq}");
        };
        assert_eq!(reply.outcome, PanelFileOutcome::Ok as i32);
        if last {
            assert_eq!(reply.saved_path, "/tmp/saved.mp4");
        }
    }
    assert!(
        started.elapsed() > cfg.panel_file_timeout * 4,
        "upload must have outlived the old 4x total timeout"
    );

    // An idle upload still times out after panel_file_timeout.
    send_payload(
        &mut ws_away,
        EnvelopePayload::PanelFileUpload(PanelFileChunk {
            node_id: "home-a".into(),
            panel_id: "p-1".into(),
            request_id: 2,
            seq: 0,
            data: vec![0xCD; 16],
            last: false,
            total_size: 32,
            media_type: PANEL_FILE_MEDIA_OCTET_STREAM.into(),
            outcome: PanelFileOutcome::Ok as i32,
            detail: String::new(),
            file_name: "idle.zip".into(),
        }),
    );
    let Some(EnvelopePayload::PanelFileUploadReply(timeout_reply)) =
        recv_until(&mut ws_away, Duration::from_secs(4), |p| {
            matches!(p, EnvelopePayload::PanelFileUploadReply(_))
        })
    else {
        panic!("expected TimedOut reply for idle upload");
    };
    assert_eq!(timeout_reply.request_id, 2);
    assert_eq!(timeout_reply.outcome, PanelFileOutcome::TimedOut as i32);
}

fn send_single_ok_chunk(ws_node: &mut ClientWs, request_id: u64, media_type: &str, bytes: &[u8]) {
    send_payload(
        ws_node,
        EnvelopePayload::PanelFileChunk(PanelFileChunk {
            node_id: "home-a".into(),
            panel_id: "p-1".into(),
            request_id,
            seq: 0,
            data: bytes.to_vec(),
            last: true,
            total_size: bytes.len() as u64,
            media_type: media_type.into(),
            outcome: PanelFileOutcome::Ok as i32,
            detail: String::new(),
            file_name: String::new(),
        }),
    );
}

#[test]
fn hub_relays_video_and_text_only_when_both_peers_declare_them() {
    let tmp = TempDir::new().expect("tmp");
    let cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    let hub = start_hub(&cfg).expect("hub");
    let addr = hub.local_addr();

    let node_tok = issue_tok(&hub, "dev-node", "Home", DeviceRole::Full, "home-a");
    let new_away_tok = issue_tok(&hub, "dev-new", "New Away", DeviceRole::Full, "");
    let old_away_tok = issue_tok(&hub, "dev-old", "Old Away", DeviceRole::Full, "");

    let mut node_hello = mk_hello("dev-node", "home-a", DeviceRole::Full, true);
    node_hello.capabilities.extend(
        [
            CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1,
            CAPABILITY_PANEL_FILE_FETCH_TEXT_V1,
        ]
        .map(String::from),
    );
    let (mut ws_node, node_welcome_caps) = connect_client(addr, &node_tok, node_hello);
    assert!(
        [
            CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1,
            CAPABILITY_PANEL_FILE_FETCH_TEXT_V1
        ]
        .iter()
        .all(|cap| node_welcome_caps.iter().any(|c| c == cap))
    );

    let mut new_away_hello = mk_hello("dev-new", "", DeviceRole::Full, true);
    new_away_hello.capabilities.extend(
        [
            CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1,
            CAPABILITY_PANEL_FILE_FETCH_TEXT_V1,
        ]
        .map(String::from),
    );
    let (mut ws_new, new_welcome_caps) = connect_client(addr, &new_away_tok, new_away_hello);
    assert!(
        [
            CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1,
            CAPABILITY_PANEL_FILE_FETCH_TEXT_V1
        ]
        .iter()
        .all(|cap| new_welcome_caps.iter().any(|c| c == cap))
    );

    let old_away_hello = mk_hello("dev-old", "", DeviceRole::Full, true);
    let (mut ws_old, old_welcome_caps) = connect_client(addr, &old_away_tok, old_away_hello);
    assert!(
        ![
            CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1,
            CAPABILITY_PANEL_FILE_FETCH_TEXT_V1
        ]
        .iter()
        .any(|cap| old_welcome_caps.iter().any(|c| c == cap))
    );

    let mp4_bytes = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isomiso2";
    let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";

    // 1. Capable away peer receives the MP4 chunk intact.
    send_file_req(&mut ws_new, "home-a", "p-1", 10, "/home/u/demo.mp4");
    let relayed_new = next_relayed_request(&mut ws_node);
    send_single_ok_chunk(&mut ws_node, relayed_new.request_id, PANEL_FILE_MEDIA_MP4, mp4_bytes);
    let delivered = recv_chunk(&mut ws_new, Duration::from_secs(2));
    assert_eq!(delivered.request_id, 10);
    assert_eq!(delivered.outcome, PanelFileOutcome::Ok as i32);
    assert_eq!(delivered.media_type, PANEL_FILE_MEDIA_MP4);
    assert_eq!(delivered.data, mp4_bytes);

    // 2. Older away peer without panel-file-fetch-video-v1 gets clean Refused (empty media_type)
    //    instead of a video chunk, and both sessions stay alive for subsequent image fetches.
    send_file_req(&mut ws_old, "home-a", "p-1", 20, "/home/u/demo.mp4");
    let relayed_old = next_relayed_request(&mut ws_node);
    send_single_ok_chunk(&mut ws_node, relayed_old.request_id, PANEL_FILE_MEDIA_MP4, mp4_bytes);
    let refused = recv_chunk(&mut ws_old, Duration::from_secs(2));
    assert_eq!(refused.request_id, 20);
    assert_eq!(refused.outcome, PanelFileOutcome::Refused as i32);
    assert!(refused.media_type.is_empty());
    assert!(refused.data.is_empty());
    assert!(refused.last);

    // 3. Text has the same rule.
    send_file_req(&mut ws_new, "home-a", "p-1", 11, "/home/u/notes.md");
    let relayed_text = next_relayed_request(&mut ws_node);
    send_single_ok_chunk(
        &mut ws_node,
        relayed_text.request_id,
        PANEL_FILE_MEDIA_TEXT,
        b"# Notes\n",
    );
    let text = recv_chunk(&mut ws_new, Duration::from_secs(2));
    assert_eq!((text.request_id, text.media_type.as_str()), (11, PANEL_FILE_MEDIA_TEXT));
    assert_eq!(text.data, b"# Notes\n");

    send_file_req(&mut ws_old, "home-a", "p-1", 22, "/home/u/notes.md");
    let relayed_text = next_relayed_request(&mut ws_node);
    send_single_ok_chunk(
        &mut ws_node,
        relayed_text.request_id,
        PANEL_FILE_MEDIA_TEXT,
        b"# Notes\n",
    );
    let refused = recv_chunk(&mut ws_old, Duration::from_secs(2));
    assert_eq!(refused.outcome, PanelFileOutcome::Refused as i32);
    assert!(refused.media_type.is_empty() && refused.data.is_empty() && refused.last);

    send_file_req(&mut ws_old, "home-a", "p-1", 21, "/home/u/chart.png");
    let relayed_png = next_relayed_request(&mut ws_node);
    send_single_ok_chunk(&mut ws_node, relayed_png.request_id, PANEL_FILE_MEDIA_PNG, png_bytes);
    let png_chunk = recv_chunk(&mut ws_old, Duration::from_secs(2));
    assert_eq!(png_chunk.request_id, 21);
    assert_eq!(png_chunk.outcome, PanelFileOutcome::Ok as i32);
    assert_eq!(png_chunk.data, png_bytes);
}
