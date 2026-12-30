use std::fs;
use std::io::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use horizon_core::Terminal;
use horizon_core::sync::{
    MAX_PANEL_FILE_CHUNK_BYTES, PanelFilePolicy, PanelUploadFile, SyncDeviceRole, SyncNodeCatalog, SyncPanelKind,
    SyncPanelRegistration, SyncPublisher, SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth,
    SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1, DeviceRole, EnvelopePayload, Hello,
    PANEL_FILE_UPLOAD_WINDOW, PROTOCOL_VERSION, PanelFileChunk, PanelFileOutcome, Ping, SyncEnvelope,
    decode_and_sanitize_envelope, encode_envelope, upload_reply,
};
use tempfile::TempDir;
use tungstenite::Message;

pub(super) type TransferSocket = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;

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

pub(super) fn issue_tok(hub: &horizon_hub::HubHandle, id: &str, name: &str, role: DeviceRole, node: &str) -> String {
    hub.with_store(|s| {
        s.issue_device(id, name, role, node, unix_now_ms())
            .expect("tok")
            .bearer_token
            .to_string()
    })
}

pub(super) fn terminal_with_lines(lines: Vec<String>) -> Terminal {
    let cols = u16::try_from(
        lines
            .iter()
            .map(|l| l.chars().count())
            .max()
            .unwrap_or(0)
            .clamp(120, 500),
    )
    .expect("columns");
    let (term, mirror_h) = Terminal::spawn_synced_mirror(8, cols, 128);
    let mut mirror_state = horizon_sync_protocol::PanelMirrorState::new("node-home", "panel-1");
    let _ = mirror_state.apply_screen_snapshot(&horizon_sync_protocol::ScreenSnapshot {
        node_id: "node-home".into(),
        panel_id: "panel-1".into(),
        epoch: 1,
        screen_rev: 1,
        base_line_no: 0,
        tail_line_no: 0,
        rows: 8,
        cols: u32::from(cols),
        cursor_row: 2,
        cursor_col: 0,
        cursor_visible: true,
        lines,
        input_modes: 0,
    });
    assert!(mirror_h.apply_mirror_state(&mirror_state));
    term
}

fn start_sub(url: &str, tok: &str, db: PathBuf, dev: &str, role: SyncDeviceRole) -> SyncSubscriber {
    let mut cfg = SyncSubscriberConfig::new(url, SyncSubscriberAuth::bearer(tok), db, dev, dev, role);
    cfg.poll_interval = Duration::from_millis(15);
    SyncSubscriber::start(cfg).expect("start sub")
}

pub(super) fn start_home_pub(
    url: &str,
    tok: &str,
    home_dir: PathBuf,
    temp_dir: PathBuf,
    term: &Terminal,
) -> SyncPublisher {
    let mut cfg = SyncPublisherConfig::new(url, tok, "dev-home", "node-home", "Home");
    (cfg.poll_interval, cfg.reconnect_min, cfg.reconnect_max) = (
        Duration::from_millis(15),
        Duration::from_millis(50),
        Duration::from_millis(100),
    );
    let working = home_dir.join("project");
    cfg.panel_file_policy = Some(PanelFilePolicy::new(Some(home_dir), Some(temp_dir)));
    let publisher = SyncPublisher::start(cfg).expect("start pub");
    publisher.set_catalog(SyncNodeCatalog {
        workspaces: vec![SyncWorkspaceSummary {
            workspace_id: "ws-1".into(),
            name: "Main".into(),
            ..Default::default()
        }],
        panels: vec![{
            let mut panel = SyncPanelRegistration::new(
                "panel-1",
                "ws-1",
                "Agent",
                SyncPanelKind::Claude,
                Some(term.sync_handle()),
            );
            panel.file_working_dir = Some(working);
            panel
        }],
        machines: Vec::new(),
        pending_restart: None,
        desktops: Vec::new(),
    });
    assert!(wait_until(Duration::from_secs(5), || publisher.is_online()));
    publisher
}

pub(super) fn exchange(socket: &mut TransferSocket, payload: EnvelopePayload) -> EnvelopePayload {
    let frame = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    socket.send(Message::Binary(frame.into())).expect("send");
    loop {
        let Message::Binary(bytes) = socket.read().expect("response") else {
            continue;
        };
        let payload = decode_and_sanitize_envelope(&bytes)
            .expect("decode")
            .payload
            .expect("payload");
        if matches!(
            payload,
            EnvelopePayload::Welcome(_) | EnvelopePayload::PanelFileChunk(_) | EnvelopePayload::PanelFileUploadReply(_)
        ) {
            return payload;
        }
    }
}

fn connect_ws_with_caps(
    hub: &horizon_hub::HubHandle,
    url: &str,
    id: &str,
    node_id: &str,
    role: DeviceRole,
    caps: &[&str],
) -> (TransferSocket, Vec<String>) {
    let key = issue_tok(hub, id, "Peer", role, node_id);
    let request = horizon_hub::build_bearer_ws_request(url, &key).expect("request");
    let (mut socket, _) = tungstenite::connect(request).expect("connect");
    if let tungstenite::stream::MaybeTlsStream::Plain(stream) = socket.get_ref() {
        stream.set_read_timeout(Some(Duration::from_secs(10))).expect("timeout");
        let _ = stream.set_nodelay(true);
    }
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: id.into(),
        node_id: node_id.into(),
        display_name: "Peer".into(),
        role: role as i32,
        capabilities: caps.iter().map(|s| (*s).to_string()).collect(),
        ..Default::default()
    };
    let EnvelopePayload::Welcome(w) = exchange(&mut socket, EnvelopePayload::Hello(hello)) else {
        panic!("expected Welcome");
    };
    (socket, w.capabilities)
}

pub(super) fn make_png_chunk(
    node_id: &str,
    request_id: u64,
    seq: u32,
    data: &[u8],
    total: u64,
    last: bool,
) -> PanelFileChunk {
    PanelFileChunk {
        node_id: node_id.into(),
        panel_id: "panel-1".into(),
        request_id,
        seq,
        data: data.to_vec(),
        last,
        total_size: total,
        media_type: "image/png".into(),
        outcome: PanelFileOutcome::Ok as i32,
        detail: String::new(),
        file_name: String::new(),
    }
}

fn spawn_scripted_upload_node(
    mut node_ws: TransferSocket,
    out_dir: PathBuf,
    stage_tx: mpsc::Sender<(Instant, Duration, Instant)>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        loop {
            let Ok(msg) = node_ws.read() else { break };
            let Message::Binary(bytes) = msg else { continue };
            let Ok(env) = decode_and_sanitize_envelope(&bytes) else {
                continue;
            };
            let Some(EnvelopePayload::PanelFileUpload(chunk)) = env.payload else {
                continue;
            };
            let node_recv_at = Instant::now();
            if chunk.seq == 0 {
                buf.clear();
            }
            buf.extend_from_slice(&chunk.data);
            let write_start = Instant::now();
            let saved_path = if chunk.last {
                let target = out_dir.join(format!("upload-{}.png", chunk.request_id));
                let mut f = fs::File::create(&target).expect("create");
                f.write_all(&buf).expect("write");
                f.sync_all().expect("sync_all");
                target.display().to_string()
            } else {
                String::new()
            };
            let write_dur = write_start.elapsed();
            let reply = upload_reply(&chunk, PanelFileOutcome::Ok, saved_path);
            let enc = encode_envelope(&SyncEnvelope {
                payload: Some(EnvelopePayload::PanelFileUploadReply(reply)),
            })
            .expect("enc");
            let reply_sent_at = Instant::now();
            node_ws.send(Message::Binary(enc.into())).expect("send reply");
            let _ = stage_tx.send((node_recv_at, write_dur, reply_sent_at));
        }
    })
}

fn measure_stage_breakdown(hub: &horizon_hub::HubHandle, url: &str, out_dir: PathBuf) {
    fs::create_dir_all(&out_dir).expect("out_dir");
    let (mut dev_ws, _) = connect_ws_with_caps(
        hub,
        url,
        "dev-saway",
        "",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1],
    );
    let (node_ws, _) = connect_ws_with_caps(
        hub,
        url,
        "dev-snode",
        "node-scripted",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1],
    );
    let (stage_tx, stage_rx) = mpsc::channel();
    let node_thread = spawn_scripted_upload_node(node_ws, out_dir, stage_tx);

    for (req_id, mib) in [(101u64, 4u32), (102u64, 16u32)] {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.resize(usize::try_from(mib).expect("mib") * 1024 * 1024, 0xCD);
        let chunks: Vec<&[u8]> = png.chunks(MAX_PANEL_FILE_CHUNK_BYTES).collect();
        let num_chunks = u32::try_from(chunks.len()).expect("chunks");
        let (mut sum_d2n, mut sum_write, mut sum_n2d) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
        let total_start = Instant::now();
        for (idx, data) in chunks.iter().enumerate() {
            let seq = u32::try_from(idx).expect("seq");
            let send_at = Instant::now();
            let EnvelopePayload::PanelFileUploadReply(reply) = exchange(
                &mut dev_ws,
                EnvelopePayload::PanelFileUpload(make_png_chunk(
                    "node-scripted",
                    req_id,
                    seq,
                    data,
                    png.len() as u64,
                    seq + 1 == num_chunks,
                )),
            ) else {
                panic!("expected upload reply");
            };
            let recv_reply_at = Instant::now();
            assert_eq!(reply.outcome, PanelFileOutcome::Ok as i32);
            let (node_recv_at, write_dur, reply_sent_at) = stage_rx.recv().expect("stage");
            sum_d2n += node_recv_at.saturating_duration_since(send_at);
            sum_write += write_dur;
            sum_n2d += recv_reply_at.saturating_duration_since(reply_sent_at);
        }
        let total = total_start.elapsed();
        eprintln!(
            "[STAGE stop-and-wait, window=1] {mib} MiB ({num_chunks} chunks): total={:.1} ms ({:.1} ms/MiB) | dev->hub->node={:.1} ms (avg {:.2} ms/chunk) | node_write+fsync={:.1} ms | node->hub->dev={:.1} ms (avg {:.2} ms/chunk)",
            total.as_secs_f64() * 1000.0,
            total.as_secs_f64() * 1000.0 / f64::from(mib),
            sum_d2n.as_secs_f64() * 1000.0,
            sum_d2n.as_secs_f64() * 1000.0 / f64::from(num_chunks),
            sum_write.as_secs_f64() * 1000.0,
            sum_n2d.as_secs_f64() * 1000.0,
            sum_n2d.as_secs_f64() * 1000.0 / f64::from(num_chunks),
        );
    }
    let _ = dev_ws.close(None);
    let _ = node_thread;
}

#[test]
fn sync_upload_latency_measurement() {
    let tmp = TempDir::new().expect("fixture");
    let home = tmp.path().canonicalize().expect("home");
    fs::create_dir(home.join("project")).expect("project");
    let term = terminal_with_lines(vec!["ready".into()]);

    let mut cfg = HubConfig::new(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), home.join("hub.sqlite"));
    cfg.panel_file_max_requests_per_window = 64;
    let hub = start_hub(&cfg).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let node_key = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let away_key = issue_tok(&hub, "dev-away", "Away", DeviceRole::Full, "");
    let mut publisher = start_home_pub(&url, &node_key, home.clone(), home.clone(), &term);
    publisher.set_allow_panel_file_fetch(true);
    let mut sub = start_sub(
        &url,
        &away_key,
        home.join("sub-bench.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
    );
    assert!(wait_until(Duration::from_secs(5), || sub.supports_panel_file_upload()));

    for mib in [4u32, 16u32] {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.resize(usize::try_from(mib).expect("mib") * 1024 * 1024, 0xAB);
        let file = PanelUploadFile::from_bytes(png, true).expect("png");
        let start = Instant::now();
        let handle = sub.upload_panel_file("node-home", "panel-1", file).expect("start");
        let saved = handle.recv_timeout(Duration::from_secs(30)).expect("saved");
        let elapsed = start.elapsed();
        eprintln!(
            "[E2E real pub+hub+sub] {mib} MiB: total={:.1} ms ({:.1} ms/MiB) saved={saved}",
            elapsed.as_secs_f64() * 1000.0,
            elapsed.as_secs_f64() * 1000.0 / f64::from(mib)
        );
    }

    assert!(sub.shutdown(Duration::from_secs(5)));
    assert!(publisher.shutdown(Duration::from_secs(5)));
    measure_stage_breakdown(&hub, &url, home.join("scripted-out"));
}

pub(super) fn send_frame(socket: &mut TransferSocket, payload: EnvelopePayload) {
    let frame = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    socket.send(Message::Binary(frame.into())).expect("send");
}

fn read_matching(socket: &mut TransferSocket, mut pred: impl FnMut(&EnvelopePayload) -> bool) -> EnvelopePayload {
    loop {
        let Message::Binary(bytes) = socket.read().expect("read frame") else {
            continue;
        };
        let payload = decode_and_sanitize_envelope(&bytes)
            .expect("decode")
            .payload
            .expect("payload");
        if pred(&payload) {
            return payload;
        }
    }
}

fn assert_pipelined_10_chunk_upload(dev_ws: &mut TransferSocket, node_ws: &mut TransferSocket, chunk_data: &[u8]) {
    let win = u32::try_from(PANEL_FILE_UPLOAD_WINDOW).expect("window");
    let chunks_total = win + 2;
    let total2 = (chunk_data.len() * usize::try_from(chunks_total).expect("chunks")) as u64;
    for seq in 0..win {
        send_frame(
            dev_ws,
            EnvelopePayload::PanelFileUpload(make_png_chunk("node-win", 2, seq, chunk_data, total2, false)),
        );
    }

    let mut received = Vec::new();
    while received.len() < PANEL_FILE_UPLOAD_WINDOW {
        let EnvelopePayload::PanelFileUpload(c) =
            read_matching(node_ws, |p| matches!(p, EnvelopePayload::PanelFileUpload(_)))
        else {
            unreachable!();
        };
        if c.request_id != 1 {
            received.push(c);
        }
    }
    let relay_id = received[0].request_id;
    for (idx, c) in received.iter().enumerate() {
        assert_eq!(c.seq, u32::try_from(idx).expect("idx"));
    }

    for c in &received[..2] {
        send_frame(
            node_ws,
            EnvelopePayload::PanelFileUploadReply(upload_reply(c, PanelFileOutcome::Ok, String::new())),
        );
    }
    for expected_seq in 0..2u32 {
        let EnvelopePayload::PanelFileUploadReply(r) =
            read_matching(dev_ws, |p| matches!(p, EnvelopePayload::PanelFileUploadReply(_)))
        else {
            unreachable!();
        };
        assert_eq!(
            (r.request_id, r.seq, r.outcome),
            (2, expected_seq, PanelFileOutcome::Ok as i32)
        );
        assert!(r.saved_path.is_empty());
    }

    for seq in win..chunks_total {
        send_frame(
            dev_ws,
            EnvelopePayload::PanelFileUpload(make_png_chunk(
                "node-win",
                2,
                seq,
                chunk_data,
                total2,
                seq + 1 == chunks_total,
            )),
        );
    }
    for c in &received[2..] {
        send_frame(
            node_ws,
            EnvelopePayload::PanelFileUploadReply(upload_reply(c, PanelFileOutcome::Ok, String::new())),
        );
    }
    for expected_seq in win..chunks_total {
        let EnvelopePayload::PanelFileUpload(c) =
            read_matching(node_ws, |p| matches!(p, EnvelopePayload::PanelFileUpload(_)))
        else {
            unreachable!();
        };
        assert_eq!((c.request_id, c.seq), (relay_id, expected_seq));
        let path = if c.last {
            "/tmp/saved.png".to_string()
        } else {
            String::new()
        };
        send_frame(
            node_ws,
            EnvelopePayload::PanelFileUploadReply(upload_reply(&c, PanelFileOutcome::Ok, path)),
        );
    }
    for expected_seq in 2..chunks_total {
        let EnvelopePayload::PanelFileUploadReply(r) =
            read_matching(dev_ws, |p| matches!(p, EnvelopePayload::PanelFileUploadReply(_)))
        else {
            unreachable!();
        };
        assert_eq!(
            (r.request_id, r.seq, r.outcome),
            (2, expected_seq, PanelFileOutcome::Ok as i32)
        );
        if expected_seq + 1 == chunks_total {
            assert_eq!(r.saved_path, "/tmp/saved.png");
        } else {
            assert!(r.saved_path.is_empty());
        }
    }
}

#[test]
fn sync_upload_window_negotiated_pipelines_8_chunks_and_refuses_9th() {
    let tmp = TempDir::new().expect("tmp");
    let mut cfg = HubConfig::new(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        tmp.path().join("hub.sqlite"),
    );
    cfg.panel_file_max_requests_per_window = 32;
    let hub = start_hub(&cfg).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let (mut dev_ws, dev_caps) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-win-away",
        "",
        DeviceRole::Full,
        &[
            CAPABILITY_PANEL_FILE_TRANSFER_V1,
            CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1,
        ],
    );
    assert!(dev_caps.iter().any(|c| c == CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1));

    let (mut node_ws, node_caps) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-win-node",
        "node-win",
        DeviceRole::Full,
        &[
            CAPABILITY_PANEL_FILE_TRANSFER_V1,
            CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1,
        ],
    );
    assert!(node_caps.iter().any(|c| c == CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1));

    let chunk_data = b"\x89PNG\r\n\x1a\n12345678";
    let win = u32::try_from(PANEL_FILE_UPLOAD_WINDOW).expect("window");
    let total = (chunk_data.len() * (PANEL_FILE_UPLOAD_WINDOW + 1)) as u64;
    for seq in 0..=win {
        send_frame(
            &mut dev_ws,
            EnvelopePayload::PanelFileUpload(make_png_chunk("node-win", 1, seq, chunk_data, total, seq == win)),
        );
    }

    let EnvelopePayload::PanelFileUploadReply(refused) =
        read_matching(&mut dev_ws, |p| matches!(p, EnvelopePayload::PanelFileUploadReply(_)))
    else {
        unreachable!();
    };
    assert_eq!(
        (refused.request_id, refused.seq, refused.outcome),
        (1, win, PanelFileOutcome::Refused as i32)
    );

    assert_pipelined_10_chunk_upload(&mut dev_ws, &mut node_ws, chunk_data);
}

#[test]
fn sync_upload_window_unnegotiated_client_and_out_of_order_refused() {
    let tmp = TempDir::new().expect("tmp");
    let cfg = HubConfig::new(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        tmp.path().join("hub.sqlite"),
    );
    let hub = start_hub(&cfg).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let (mut old_dev, old_caps) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-old-away",
        "",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1],
    );
    assert!(!old_caps.iter().any(|c| c == CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1));

    let (_node_ws, _) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-ooo-node",
        "node-ooo",
        DeviceRole::Full,
        &[
            CAPABILITY_PANEL_FILE_TRANSFER_V1,
            CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1,
        ],
    );

    // Without window capability, sending a second chunk before seq 0 reply is refused.
    let chunk_data = b"\x89PNG\r\n\x1a\n1234";
    let total = (chunk_data.len() * 2) as u64;
    send_frame(
        &mut old_dev,
        EnvelopePayload::PanelFileUpload(make_png_chunk("node-ooo", 10, 0, chunk_data, total, false)),
    );
    send_frame(
        &mut old_dev,
        EnvelopePayload::PanelFileUpload(make_png_chunk("node-ooo", 10, 1, chunk_data, total, true)),
    );
    let EnvelopePayload::PanelFileUploadReply(r) =
        read_matching(&mut old_dev, |p| matches!(p, EnvelopePayload::PanelFileUploadReply(_)))
    else {
        unreachable!();
    };
    assert_eq!(
        (r.request_id, r.seq, r.outcome),
        (10, 1, PanelFileOutcome::Refused as i32)
    );

    // With window capability, out-of-order seq (0 then 2) is refused.
    let (mut win_dev, _) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-ooo-win",
        "",
        DeviceRole::Full,
        &[
            CAPABILITY_PANEL_FILE_TRANSFER_V1,
            CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1,
        ],
    );
    let total3 = (chunk_data.len() * 3) as u64;
    send_frame(
        &mut win_dev,
        EnvelopePayload::PanelFileUpload(make_png_chunk("node-ooo", 11, 0, chunk_data, total3, false)),
    );
    send_frame(
        &mut win_dev,
        EnvelopePayload::PanelFileUpload(make_png_chunk("node-ooo", 11, 2, chunk_data, total3, true)),
    );
    let EnvelopePayload::PanelFileUploadReply(r) =
        read_matching(&mut win_dev, |p| matches!(p, EnvelopePayload::PanelFileUploadReply(_)))
    else {
        unreachable!();
    };
    assert_eq!(
        (r.request_id, r.seq, r.outcome),
        (11, 2, PanelFileOutcome::Refused as i32)
    );
}

#[test]
fn sync_upload_window_paces_older_home_without_window_capability() {
    let tmp = TempDir::new().expect("tmp");
    let cfg = HubConfig::new(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        tmp.path().join("hub.sqlite"),
    );
    let hub = start_hub(&cfg).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let (mut dev_ws, _) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-pace-away",
        "",
        DeviceRole::Full,
        &[
            CAPABILITY_PANEL_FILE_TRANSFER_V1,
            CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1,
        ],
    );
    let (mut old_node, node_caps) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-pace-node",
        "node-old",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1],
    );
    assert!(!node_caps.iter().any(|c| c == CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1));

    let chunk_data = b"\x89PNG\r\n\x1a\n1234";
    let total = (chunk_data.len() * 4) as u64;
    for seq in 0..4u32 {
        send_frame(
            &mut dev_ws,
            EnvelopePayload::PanelFileUpload(make_png_chunk("node-old", 20, seq, chunk_data, total, seq == 3)),
        );
    }

    // Older home receives seq 0 first; seq 1 must NOT arrive until seq 0 is acknowledged.
    let EnvelopePayload::PanelFileUpload(c0) =
        read_matching(&mut old_node, |p| matches!(p, EnvelopePayload::PanelFileUpload(_)))
    else {
        unreachable!();
    };
    assert_eq!(c0.seq, 0);
    if let tungstenite::stream::MaybeTlsStream::Plain(stream) = old_node.get_ref() {
        stream
            .set_read_timeout(Some(Duration::from_millis(120)))
            .expect("timeout");
    }
    let unexpected = old_node.read();
    assert!(
        matches!(
            unexpected,
            Err(tungstenite::Error::Io(ref e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
        ),
        "older home must not receive seq 1 before acknowledging seq 0, got {unexpected:?}"
    );
    if let tungstenite::stream::MaybeTlsStream::Plain(stream) = old_node.get_ref() {
        stream.set_read_timeout(Some(Duration::from_secs(10))).expect("timeout");
    }

    // Acknowledge seq 0..3 one by one; hub releases each queued chunk in order.
    let mut current = c0;
    for expected_seq in 0..4u32 {
        assert_eq!(current.seq, expected_seq);
        let path = if current.last {
            "/tmp/paced.png".to_string()
        } else {
            String::new()
        };
        send_frame(
            &mut old_node,
            EnvelopePayload::PanelFileUploadReply(upload_reply(&current, PanelFileOutcome::Ok, path)),
        );
        let EnvelopePayload::PanelFileUploadReply(r) =
            read_matching(&mut dev_ws, |p| matches!(p, EnvelopePayload::PanelFileUploadReply(_)))
        else {
            unreachable!();
        };
        assert_eq!(
            (r.request_id, r.seq, r.outcome),
            (20, expected_seq, PanelFileOutcome::Ok as i32)
        );
        if expected_seq < 3 {
            let EnvelopePayload::PanelFileUpload(next) =
                read_matching(&mut old_node, |p| matches!(p, EnvelopePayload::PanelFileUpload(_)))
            else {
                unreachable!();
            };
            current = next;
        } else {
            assert_eq!(r.saved_path, "/tmp/paced.png");
        }
    }
}

#[test]
fn sync_hub_session_drains_buffered_frames_waker_and_peer_close() {
    let tmp = TempDir::new().expect("tmp");
    let cfg = HubConfig::new(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        tmp.path().join("hub.sqlite"),
    );
    let hub = start_hub(&cfg).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let (mut dev_ws, _) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-buf-away",
        "",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1],
    );

    // Queue 24 Ping frames (> 16 per-turn drain cap) in one flush so multiple frames land in
    // tungstenite's internal ReadBuffer in a single read with no further OS readiness event.
    let count = 24u64;
    for seq in 1..=count {
        let frame = encode_envelope(&SyncEnvelope {
            payload: Some(EnvelopePayload::Ping(Ping {
                seq,
                sent_at_ms: seq,
                node_health: None,
            })),
        })
        .expect("encode");
        dev_ws.write(Message::Binary(frame.into())).expect("write");
    }
    dev_ws.flush().expect("flush");

    let mut pongs = Vec::new();
    while pongs.len() < usize::try_from(count).expect("count") {
        let EnvelopePayload::Pong(pong) = read_matching(&mut dev_ws, |p| matches!(p, EnvelopePayload::Pong(_))) else {
            unreachable!();
        };
        pongs.push(pong.seq);
    }
    assert_eq!(pongs, (1..=count).collect::<Vec<_>>());

    // Trigger a waker (new node connect -> BoardSummary push) while dev_ws also sends a Ping.
    let (_node_ws, _) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-buf-node",
        "node-buf",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1],
    );
    send_frame(
        &mut dev_ws,
        EnvelopePayload::Ping(Ping {
            seq: 99,
            sent_at_ms: 99,
            node_health: None,
        }),
    );
    let mut saw_summary = false;
    let mut saw_pong = false;
    while !saw_summary || !saw_pong {
        let payload = read_matching(&mut dev_ws, |p| {
            matches!(p, EnvelopePayload::BoardSummary(_) | EnvelopePayload::Pong(_))
        });
        match payload {
            EnvelopePayload::BoardSummary(_) => saw_summary = true,
            EnvelopePayload::Pong(p) if p.seq == 99 => saw_pong = true,
            _ => {}
        }
    }

    // Peer close is noticed promptly and removes the device from online status.
    if let tungstenite::stream::MaybeTlsStream::Plain(stream) = dev_ws.get_ref() {
        let _ = stream.shutdown(std::net::Shutdown::Both);
    }
    drop(dev_ws);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.devices()
            .expect("devices")
            .iter()
            .find(|d| d.device_id == "dev-buf-away")
            .is_some_and(|d| !d.online)
    }));
}
