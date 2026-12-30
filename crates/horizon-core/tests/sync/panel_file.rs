use std::fs;
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use horizon_core::Terminal;
use horizon_core::sync::{
    MAX_PANEL_FILE_CHUNK_BYTES, PanelFileFetchError, PanelFilePolicy, SyncDeviceRole, SyncNodeCatalog, SyncPanelKind,
    SyncPanelRegistration, SyncPublisher, SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth,
    SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_PANEL_FILE_FETCH_V1, DeviceRole, EnvelopePayload, PROTOCOL_VERSION, SyncEnvelope, Welcome,
    decode_and_sanitize_envelope, decode_hello_frame, encode_envelope,
};
use tempfile::TempDir;
use tungstenite::Message;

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

fn issue_tok(hub: &horizon_hub::HubHandle, id: &str, name: &str, role: DeviceRole, node: &str) -> String {
    hub.with_store(|s| {
        s.issue_device(id, name, role, node, unix_now_ms())
            .expect("tok")
            .bearer_token
            .to_string()
    })
}

fn terminal_with_lines(lines: Vec<String>) -> Terminal {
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

fn start_sub(url: &str, tok: &str, db: std::path::PathBuf, dev: &str, role: SyncDeviceRole) -> SyncSubscriber {
    let mut cfg = SyncSubscriberConfig::new(url, SyncSubscriberAuth::bearer(tok), db, dev, dev, role);
    cfg.poll_interval = Duration::from_millis(15);
    SyncSubscriber::start(cfg).expect("start sub")
}

fn start_home_pub(
    url: &str,
    tok: &str,
    home_dir: std::path::PathBuf,
    temp_dir: std::path::PathBuf,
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
    set_file_catalog(&publisher, working, term);
    assert!(wait_until(Duration::from_secs(3), || publisher.is_online()));
    publisher
}

fn set_file_catalog(publisher: &SyncPublisher, working: std::path::PathBuf, term: &Terminal) {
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
}

#[test]
fn subscriber_fetches_multichunk_png_and_pdf_and_respects_home_toggle() {
    let tmp = TempDir::new().expect("tmp");
    let (home_dir, temp_dir) = (tmp.path().join("home"), tmp.path().join("tmp"));
    fs::create_dir_all(&home_dir).expect("home");
    fs::create_dir_all(&temp_dir).expect("tmp");

    let mut big_png = b"\x89PNG\r\n\x1a\n".to_vec();
    big_png.resize(MAX_PANEL_FILE_CHUNK_BYTES + 4_096, 0xAB);
    let png_path = home_dir.join("render.png");
    let pdf_bytes = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog >>\nendobj\n".to_vec();
    let pdf_path = temp_dir.join("summary.pdf");
    let other_path = home_dir.join("unmentioned.png");
    fs::write(&png_path, &big_png).expect("write png");
    fs::write(&pdf_path, &pdf_bytes).expect("write pdf");
    fs::write(&other_path, &big_png).expect("write other");

    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    hub_cfg.flush_interval = Duration::from_millis(30);
    let hub = start_hub(&hub_cfg).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let tok_node = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_full = issue_tok(&hub, "dev-away", "Away", DeviceRole::Full, "");
    let tok_view = issue_tok(&hub, "dev-view", "Viewer", DeviceRole::ViewAndApprove, "");

    let term = terminal_with_lines(vec![
        format!("[image] {}", png_path.display()),
        format!("[pdf] {}", pdf_path.display()),
    ]);
    let mut publisher = start_home_pub(&url, &tok_node, home_dir, temp_dir, &term);

    let mut sub_full = start_sub(
        &url,
        &tok_full,
        tmp.path().join("sub-full.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
    );
    assert!(wait_until(Duration::from_secs(3), || {
        sub_full.is_online() && sub_full.supports_panel_file_fetch()
    }));

    // Default OFF: home returns Disabled.
    let res_off = sub_full
        .request_panel_file("node-home", "panel-1", &png_path.to_string_lossy())
        .expect("queue")
        .recv_timeout(Duration::from_secs(3));
    assert_eq!(res_off, Err(PanelFileFetchError::Disabled));

    // Turn ON dynamically on the home node: multi-chunk PNG and temp-dir PDF succeed.
    publisher.set_allow_panel_file_fetch(true);
    let got_png = sub_full
        .request_panel_file("node-home", "panel-1", &png_path.to_string_lossy())
        .expect("queue png")
        .recv_timeout(Duration::from_secs(3))
        .expect("fetch png");
    assert_eq!((got_png.media_type.as_str(), got_png.bytes), ("image/png", big_png));

    let got_pdf = sub_full
        .request_panel_file("node-home", "panel-1", &pdf_path.to_string_lossy())
        .expect("queue pdf")
        .recv_timeout(Duration::from_secs(3))
        .expect("fetch pdf");
    assert_eq!(
        (got_pdf.media_type.as_str(), got_pdf.bytes),
        ("application/pdf", pdf_bytes)
    );

    // Unmentioned file in home is refused.
    let res_other = sub_full
        .request_panel_file("node-home", "panel-1", &other_path.to_string_lossy())
        .expect("queue unmentioned")
        .recv_timeout(Duration::from_secs(3));
    assert_eq!(res_other, Err(PanelFileFetchError::Refused));

    // ViewAndApprove subscriber is denied locally before sending.
    let mut sub_view = start_sub(
        &url,
        &tok_view,
        tmp.path().join("sub-view.sqlite"),
        "dev-view",
        SyncDeviceRole::ViewAndApprove,
    );
    assert!(wait_until(Duration::from_secs(3), || sub_view.is_online()));
    assert_eq!(
        sub_view
            .request_panel_file("node-home", "panel-1", &png_path.to_string_lossy())
            .err(),
        Some(PanelFileFetchError::RoleDenied)
    );

    assert!(sub_view.shutdown(Duration::from_secs(2)));
    assert!(sub_full.shutdown(Duration::from_secs(2)));
    assert!(publisher.shutdown(Duration::from_secs(2)));
}

#[test]
fn subscriber_never_sends_panel_file_request_to_old_home_without_capability() {
    let tmp = TempDir::new().expect("tmp");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake old hub");
    let addr = listener.local_addr().expect("addr");
    let saw_file_req = Arc::new(AtomicBool::new(false));
    let saw_flag = Arc::clone(&saw_file_req);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);

    let server = std::thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else { return };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(30)));
        let Ok(mut ws) = tungstenite::accept(stream) else {
            return;
        };
        let hello = loop {
            match ws.read() {
                Ok(Message::Binary(bytes)) => {
                    if let Ok(h) = decode_hello_frame(&bytes) {
                        break h;
                    }
                }
                Err(tungstenite::Error::Io(ref e))
                    if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                _ => return,
            }
        };
        // Send Welcome WITHOUT CAPABILITY_PANEL_FILE_FETCH_V1.
        let welcome = Welcome {
            protocol_version: PROTOCOL_VERSION,
            store_id: "old-store".into(),
            role: hello.role,
            capabilities: vec!["line_log_v2".into()],
            server_time_ms: unix_now_ms(),
            acked_input_seq: 0,
        };
        assert!(!welcome.capabilities.iter().any(|c| c == CAPABILITY_PANEL_FILE_FETCH_V1));
        let bytes = encode_envelope(&SyncEnvelope {
            payload: Some(EnvelopePayload::Welcome(welcome)),
        })
        .expect("enc welcome");
        let _ = ws.send(Message::Binary(bytes.into()));

        while !stop_flag.load(Ordering::Acquire) {
            match ws.read() {
                Ok(Message::Binary(b)) => {
                    if let Ok(env) = decode_and_sanitize_envelope(&b)
                        && matches!(env.payload, Some(EnvelopePayload::PanelFileRequest(_)))
                    {
                        saw_flag.store(true, Ordering::Release);
                    }
                }
                Err(tungstenite::Error::Io(ref e))
                    if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                _ => break,
            }
        }
    });

    let mut cfg = SyncSubscriberConfig::new(
        &format!("ws://{addr}/sync"),
        SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef"),
        tmp.path().join("sub-old.sqlite"),
        "dev-away",
        "Away",
        SyncDeviceRole::Full,
    );
    cfg.poll_interval = Duration::from_millis(15);
    let mut sub = SyncSubscriber::start(cfg).expect("start sub");
    assert!(wait_until(Duration::from_secs(3), || sub.is_online()));
    assert!(!sub.supports_panel_file_fetch());
    assert_eq!(
        sub.request_panel_file("old-home", "panel-1", "/home/user/a.png").err(),
        Some(PanelFileFetchError::Unsupported)
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(!saw_file_req.load(Ordering::Acquire));

    stop.store(true, Ordering::Release);
    assert!(sub.shutdown(Duration::from_secs(2)));
    let _ = server.join();
}

#[test]
fn subscriber_receives_timeout_when_node_stalls() {
    let tmp = TempDir::new().expect("tmp");
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    hub_cfg.flush_interval = Duration::from_millis(25);
    hub_cfg.panel_file_timeout = Duration::from_millis(200);
    let hub = start_hub(&hub_cfg).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let tok_node = hub.with_store(|s| {
        s.issue_device("dev-stall", "Stall Node", DeviceRole::Full, "stall-node", unix_now_ms())
            .expect("node tok")
            .bearer_token
            .to_string()
    });
    let tok_away = hub.with_store(|s| {
        s.issue_device("dev-away", "Away", DeviceRole::Full, "", unix_now_ms())
            .expect("away tok")
            .bearer_token
            .to_string()
    });

    // Connect a capable fake node that silently ignores PanelFileRequest.
    let req = horizon_hub::build_bearer_ws_request(&url, &tok_node).expect("req");
    let (mut ws_node, _) = tungstenite::connect(req).expect("connect node");
    let hello = horizon_sync_protocol::Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: "dev-stall".into(),
        node_id: "stall-node".into(),
        display_name: "Stall Node".into(),
        color_idx: 0,
        role: DeviceRole::Full as i32,
        capabilities: vec![CAPABILITY_PANEL_FILE_FETCH_V1.into()],
        known_store_id: String::new(),
        ..Default::default()
    };
    let hello_bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::Hello(hello)),
    })
    .expect("enc");
    ws_node.send(Message::Binary(hello_bytes.into())).expect("send hello");
    // Wait for Welcome so node is registered online.
    let _ = ws_node.read().expect("welcome");

    let mut sub_cfg = SyncSubscriberConfig::new(
        &url,
        SyncSubscriberAuth::bearer(&tok_away),
        tmp.path().join("sub-timeout.sqlite"),
        "dev-away",
        "Away",
        SyncDeviceRole::Full,
    );
    sub_cfg.poll_interval = Duration::from_millis(15);
    let mut sub = SyncSubscriber::start(sub_cfg).expect("start sub");
    assert!(wait_until(Duration::from_secs(3), || {
        sub.is_online() && sub.supports_panel_file_fetch()
    }));

    let handle = sub
        .request_panel_file("stall-node", "panel-1", "/home/user/stall.png")
        .expect("queue");
    assert_eq!(
        handle.recv_timeout(Duration::from_secs(3)),
        Err(PanelFileFetchError::TimedOut)
    );

    assert!(sub.shutdown(Duration::from_secs(2)));
    let _ = ws_node.close(None);
}

type TransferSocket = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;

fn exchange(socket: &mut TransferSocket, payload: EnvelopePayload) -> EnvelopePayload {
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

fn transfer_client(hub: &horizon_hub::HubHandle, url: &str, id: &str, role: DeviceRole) -> TransferSocket {
    use horizon_sync_protocol::{CAPABILITY_PANEL_FILE_TRANSFER_V1, Hello};
    let key = issue_tok(hub, id, "Away", role, "");
    let request = horizon_hub::build_bearer_ws_request(url, &key).expect("request");
    let (mut socket, _) = tungstenite::connect(request).expect("connect");
    if let tungstenite::stream::MaybeTlsStream::Plain(stream) = socket.get_ref() {
        stream.set_read_timeout(Some(Duration::from_secs(3))).expect("timeout");
    }
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: id.into(),
        display_name: "Away".into(),
        role: role as i32,
        capabilities: vec![CAPABILITY_PANEL_FILE_TRANSFER_V1.into()],
        ..Default::default()
    };
    assert!(
        matches!(exchange(&mut socket, EnvelopePayload::Hello(hello)), EnvelopePayload::Welcome(w)
            if w.capabilities.iter().any(|c| c == CAPABILITY_PANEL_FILE_TRANSFER_V1))
    );
    socket
}

#[test]
fn sync_transfer_uploads_in_order_and_previews_only_panel_files() {
    use horizon_sync_protocol::PanelFileOutcome;
    use std::os::unix::fs::PermissionsExt as _;

    let fixture_dir = TempDir::new().expect("fixture");
    let root = fixture_dir.path().canonicalize().expect("root");
    let home = root.join("home");
    let scratch_dir = root.join("tmp");
    let outside_dir = root.join("outside");
    let cwd = home.join("github/tide-pool");
    let sibling_dir = home.join("github/tide-pool-wt/briefs/s");
    let ssh_dir = home.join(".ssh");
    for dir in [&home, &scratch_dir, &outside_dir, &cwd, &sibling_dir, &ssh_dir] {
        fs::create_dir_all(dir).expect("create dir");
    }
    let project_file = cwd.join("result.pdf");
    let sibling_file = sibling_dir.join("1.pdf");
    let temp_file = scratch_dir.join("capture.pdf");
    let refused_file = ssh_dir.join("key.pdf");
    let outside = outside_dir.join("other.pdf");
    let bytes = b"%PDF-1.7\nexample";
    for file in [&project_file, &sibling_file, &temp_file, &refused_file, &outside] {
        fs::write(file, bytes).expect("write");
    }
    let term = terminal_with_lines(vec![
        project_file.display().to_string(),
        sibling_file.display().to_string(),
        temp_file.display().to_string(),
        refused_file.display().to_string(),
        outside.display().to_string(),
    ]);
    let address = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0));
    let mut cfg = HubConfig::new(address, root.join("hub.sqlite"));
    cfg.panel_file_max_requests_per_window = 32;
    let hub = start_hub(&cfg).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let node_key = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let mut full = transfer_client(&hub, &url, "dev-full", DeviceRole::Full);
    let publisher = start_home_pub(&url, &node_key, home, scratch_dir, &term);
    let mut view = transfer_client(&hub, &url, "dev-view", DeviceRole::ViewAndApprove);
    assert_eq!(
        send_upload_chunk(&mut full, 1, 0, bytes, bytes.len() as u64, true).outcome,
        PanelFileOutcome::Disabled as i32
    );
    publisher.set_allow_panel_file_fetch(true);
    assert_eq!(
        send_upload_chunk(&mut view, 2, 0, bytes, bytes.len() as u64, true).outcome,
        PanelFileOutcome::Refused as i32
    );
    assert_eq!(
        send_upload_chunk(&mut full, 3, 0, b"invalid", bytes.len() as u64, false).outcome,
        PanelFileOutcome::Refused as i32
    );
    let ack = send_upload_chunk(&mut full, 4, 0, &bytes[..8], bytes.len() as u64, false);
    assert_eq!(
        (ack.outcome, ack.saved_path.as_str()),
        (PanelFileOutcome::Ok as i32, "")
    );
    let reply = send_upload_chunk(&mut full, 4, 1, &bytes[8..], bytes.len() as u64, true);
    assert_eq!(reply.outcome, PanelFileOutcome::Ok as i32);
    let saved = std::path::Path::new(&reply.saved_path);
    assert_eq!(fs::read(saved).expect("saved"), bytes);
    assert_eq!(fs::metadata(saved).expect("mode").permissions().mode() & 0o777, 0o600);
    assert_eq!(
        fs::metadata(saved.parent().expect("folder"))
            .expect("mode")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let updated = terminal_with_lines(vec![
        project_file.display().to_string(),
        sibling_file.display().to_string(),
        temp_file.display().to_string(),
        refused_file.display().to_string(),
        outside.display().to_string(),
        reply.saved_path.clone(),
    ]);
    set_file_catalog(&publisher, cwd, &updated);
    assert_preview_outcomes(
        &mut full,
        &[saved, &project_file, &sibling_file, &temp_file],
        &[&outside, &refused_file],
        bytes,
    );
}

fn send_upload_chunk(
    socket: &mut TransferSocket,
    id: u64,
    seq: u32,
    data: &[u8],
    total_size: u64,
    last: bool,
) -> horizon_sync_protocol::PanelFileUploadReply {
    use horizon_sync_protocol::{PanelFileChunk, PanelFileOutcome};

    let upload = PanelFileChunk {
        node_id: "node-home".into(),
        panel_id: "panel-1".into(),
        request_id: id,
        seq,
        data: data.into(),
        total_size,
        last,
        media_type: "application/pdf".into(),
        outcome: PanelFileOutcome::Ok as i32,
        detail: String::new(),
        file_name: String::new(),
    };
    let EnvelopePayload::PanelFileUploadReply(reply) = exchange(socket, EnvelopePayload::PanelFileUpload(upload))
    else {
        panic!("upload reply")
    };
    assert_eq!((reply.request_id, reply.seq), (id, seq));
    reply
}

fn assert_preview_outcomes(
    socket: &mut TransferSocket,
    allowed: &[&std::path::Path],
    blocked: &[&std::path::Path],
    expected_bytes: &[u8],
) {
    use horizon_sync_protocol::{PanelFileOutcome, PanelFileRequest};

    let preview = |sock: &mut TransferSocket, path: &std::path::Path| {
        let request = PanelFileRequest {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            request_id: 5,
            path: path.display().to_string(),
        };
        let EnvelopePayload::PanelFileChunk(chunk) = exchange(sock, EnvelopePayload::PanelFilePreview(request)) else {
            panic!("preview")
        };
        chunk
    };
    for path in allowed {
        assert_eq!(preview(socket, path).data, expected_bytes, "{}", path.display());
    }
    for path in blocked {
        let denied = preview(socket, path);
        assert_eq!(denied.outcome, PanelFileOutcome::Refused as i32, "{}", path.display());
        assert_eq!(denied.data.as_slice(), b"");
        assert_eq!(denied.detail, "");
    }
}

#[test]
fn sync_subscriber_uploads_a_multichunk_file_and_reports_each_refusal() {
    use horizon_core::sync::{PanelFileUploadError, PanelUploadFile};

    let tmp = TempDir::new().expect("fixture");
    let home = tmp.path().canonicalize().expect("home");
    fs::create_dir(home.join("project")).expect("project");
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.resize(2 * MAX_PANEL_FILE_CHUNK_BYTES + 4_096, 0xCD);
    let local = home.join("away-screenshot.png");
    fs::write(&local, &png).expect("local file");
    let term = terminal_with_lines(vec!["ready".into()]);
    let address = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0));
    let hub = start_hub(&HubConfig::new(address, home.join("hub.sqlite"))).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let node_key = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let full_key = issue_tok(&hub, "dev-away", "Away", DeviceRole::Full, "");
    let view_key = issue_tok(&hub, "dev-view", "Viewer", DeviceRole::ViewAndApprove, "");
    let mut publisher = start_home_pub(&url, &node_key, home.clone(), home.clone(), &term);
    let mut full = start_sub(
        &url,
        &full_key,
        home.join("sub-full.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
    );
    let mut view = start_sub(
        &url,
        &view_key,
        home.join("sub-view.sqlite"),
        "dev-view",
        SyncDeviceRole::ViewAndApprove,
    );
    assert!(wait_until(Duration::from_secs(3), || {
        full.supports_panel_file_upload() && view.supports_panel_file_upload()
    }));
    let file = || PanelUploadFile::open(&local, true).expect("checked file");
    let wait = Duration::from_secs(5);

    assert_eq!(
        view.upload_panel_file("node-home", "panel-1", file()).err(),
        Some(PanelFileUploadError::RoleDenied)
    );
    let disabled = full.upload_panel_file("node-home", "panel-1", file()).expect("start");
    assert_eq!(disabled.recv_timeout(wait), Err(PanelFileUploadError::Disabled));

    publisher.set_allow_panel_file_fetch(true);
    let unknown_panel = full.upload_panel_file("node-home", "panel-9", file()).expect("start");
    assert_eq!(unknown_panel.recv_timeout(wait), Err(PanelFileUploadError::Refused));
    let unknown_home = full.upload_panel_file("node-else", "panel-1", file()).expect("start");
    assert_eq!(unknown_home.recv_timeout(wait), Err(PanelFileUploadError::Unavailable));

    let upload = full.upload_panel_file("node-home", "panel-1", file()).expect("start");
    assert_eq!(
        full.upload_panel_file("node-home", "panel-1", file()).err(),
        Some(PanelFileUploadError::Busy)
    );
    let saved = upload.recv_timeout(wait).expect("saved path");
    assert_eq!(upload.progress(), (png.len() as u64, png.len() as u64));
    let saved = std::path::Path::new(&saved);
    let cache = if cfg!(target_os = "macos") {
        "Library/Caches"
    } else {
        ".cache"
    };
    assert!(saved.starts_with(home.join(cache).join("horizon/panel-files")));
    assert!(!home.join(".horizon-panel-files").exists());
    assert_eq!(saved.extension().and_then(|e| e.to_str()), Some("png"));
    assert_eq!(fs::read(saved).expect("saved file"), png);

    let second = full.upload_panel_file("node-home", "panel-1", file()).expect("start");
    let second = second.recv_timeout(wait).expect("second path");
    assert_ne!(std::path::Path::new(&second), saved);

    assert!(full.shutdown(Duration::from_secs(2)));
    assert!(view.shutdown(Duration::from_secs(2)));
    assert!(publisher.shutdown(Duration::from_secs(2)));
}

fn seed_scrollback_terminal(cols: u16, rows: u16, target_lines: u64, screen_lines: Vec<String>) -> Terminal {
    let (term, mirror_h) = Terminal::spawn_synced_mirror(rows, cols, horizon_sync_protocol::MAX_SYNC_SCROLLBACK_LINES);
    let mut mirror_state = horizon_sync_protocol::PanelMirrorState::new("node-home", "panel-1");
    let filler = "x".repeat(40);
    let mut batch_lines = Vec::with_capacity(horizon_sync_protocol::MAX_BATCH_LINES);
    let mut line_no = 0u64;
    while line_no < target_lines {
        batch_lines.clear();
        let count = (target_lines - line_no).min(horizon_sync_protocol::MAX_BATCH_LINES as u64);
        for i in 0..count {
            batch_lines.push(format!("log {:06} {filler}", line_no + i));
        }
        let _ = mirror_state.apply_line_log_batch(&horizon_sync_protocol::LineLogBatch {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            epoch: 1,
            base_line_no: 0,
            start_line_no: line_no,
            lines: batch_lines.clone(),
        });
        line_no += count;
    }
    let _ = mirror_state.apply_screen_snapshot(&horizon_sync_protocol::ScreenSnapshot {
        node_id: "node-home".into(),
        panel_id: "panel-1".into(),
        epoch: 1,
        screen_rev: 1,
        base_line_no: 0,
        tail_line_no: line_no,
        rows: u32::from(rows),
        cols: u32::from(cols),
        cursor_row: 3,
        cursor_col: 0,
        cursor_visible: true,
        lines: screen_lines,
        input_modes: 0,
    });
    assert!(mirror_h.apply_mirror_state(&mirror_state));
    term
}

#[test]
fn sync_panel_file_scans_long_scrollback_off_session_thread() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    let temp = dir.path().join("tmp");
    let project = home.join("project");
    let docs = project.join("docs");
    fs::create_dir_all(&docs).expect("docs");
    fs::create_dir_all(&temp).expect("temp");

    let mut png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".to_vec();
    png.resize(8192, b'P');
    let shot = docs.join("shot.png");
    let missing = docs.join("does-not-exist.png");
    fs::write(&shot, &png).expect("write png");

    let term = seed_scrollback_terminal(
        250,
        40,
        4_000,
        vec![format!("abs: {}", shot.display()), "rel: docs/shot.png".into()],
    );
    assert!(term.history_size() >= 1_000);

    let hub = start_hub(&HubConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        dir.path().join("hub.sqlite"),
    ))
    .expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let node_tok = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let sub_tok = issue_tok(&hub, "dev-away", "Away", DeviceRole::Full, "");

    let mut publisher = start_home_pub(&url, &node_tok, home, temp, &term);
    publisher.set_allow_panel_file_fetch(true);
    let mut sub = start_sub(
        &url,
        &sub_tok,
        dir.path().join("away.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
    );
    assert!(wait_until(Duration::from_secs(3), || {
        sub.supports_panel_file_fetch()
    }));

    let wait = Duration::from_secs(5);

    // 1. Existing absolute path (newest-first hit on off-session worker)
    let fetched_abs = sub
        .request_panel_file("node-home", "panel-1", &shot.to_string_lossy())
        .expect("start abs")
        .recv_timeout(wait)
        .expect("fetch abs");
    assert_eq!(fetched_abs.bytes, png);

    // 2. Relative path stays refused on the home
    let rel_err = sub
        .request_panel_file("node-home", "panel-1", "docs/shot.png")
        .expect("start rel")
        .recv_timeout(wait)
        .expect_err("relative path must refuse");
    assert_eq!(rel_err, PanelFileFetchError::Refused);

    // 3. Missing absolute path (forces full bounded scrollback scan on off-session worker)
    let missing_err = sub
        .request_panel_file("node-home", "panel-1", &missing.to_string_lossy())
        .expect("start missing")
        .recv_timeout(wait)
        .expect_err("missing must refuse");
    assert_eq!(missing_err, PanelFileFetchError::Refused);

    assert!(sub.shutdown(Duration::from_secs(2)));
    assert!(publisher.shutdown(Duration::from_secs(2)));
}
