use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use horizon_core::Terminal;
use horizon_core::sync::{
    PanelFilePolicy, SyncNodeCatalog, SyncPanelKind, SyncPanelRegistration, SyncPublisher, SyncPublisherConfig,
    SyncWorkspaceSummary,
};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_PANEL_FILE_DISCARD_V1, CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1,
    DeviceRole, EnvelopePayload, Hello, PROTOCOL_VERSION, PanelFileChunk, PanelFileDiscard, PanelFileDiscardOutcome,
    PanelFileOutcome, Ping, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope, upload_reply,
};
use tempfile::TempDir;
use tungstenite::Message;

type TransferSocket = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;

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

fn start_home_pub(url: &str, tok: &str, home_dir: PathBuf, temp_dir: PathBuf, term: &Terminal) -> SyncPublisher {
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

fn send_frame(socket: &mut TransferSocket, payload: EnvelopePayload) {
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
    send_frame(&mut socket, EnvelopePayload::Hello(hello));
    let EnvelopePayload::Welcome(w) = read_matching(&mut socket, |p| matches!(p, EnvelopePayload::Welcome(_))) else {
        unreachable!();
    };
    (socket, w.capabilities)
}

fn send_discard(socket: &mut TransferSocket, req: PanelFileDiscard) -> PanelFileDiscardOutcome {
    send_frame(socket, EnvelopePayload::PanelFileDiscard(req));
    let EnvelopePayload::PanelFileDiscardReply(reply) =
        read_matching(socket, |p| matches!(p, EnvelopePayload::PanelFileDiscardReply(_)))
    else {
        unreachable!();
    };
    PanelFileDiscardOutcome::try_from(reply.outcome).expect("outcome")
}

fn discard_path(
    socket: &mut TransferSocket,
    node_id: &str,
    request_id: u64,
    saved_path: impl Into<String>,
) -> PanelFileDiscardOutcome {
    send_discard(
        socket,
        PanelFileDiscard {
            node_id: node_id.into(),
            panel_id: "panel-1".into(),
            request_id,
            saved_path: saved_path.into(),
            upload_request_id: 0,
        },
    )
}

fn png_chunk(node_id: &str, request_id: u64, data: &[u8], total_size: u64, last: bool) -> PanelFileChunk {
    PanelFileChunk {
        node_id: node_id.into(),
        panel_id: "panel-1".into(),
        request_id,
        seq: 0,
        data: data.to_vec(),
        last,
        total_size,
        media_type: "image/png".into(),
        outcome: PanelFileOutcome::Ok as i32,
        detail: String::new(),
        file_name: String::new(),
    }
}

#[test]
fn sync_discard_e2e_deletes_saved_file_and_enforces_role_setting_and_path_rules() {
    let tmp = TempDir::new().expect("tmp");
    let home = tmp.path().canonicalize().expect("home");
    fs::create_dir(home.join("project")).expect("project");
    let term = terminal_with_lines(vec!["ready".into()]);

    let mut cfg = HubConfig::new(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), home.join("hub.sqlite"));
    cfg.panel_file_max_requests_per_window = 32;
    let hub = start_hub(&cfg).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let node_key = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let mut publisher = start_home_pub(&url, &node_key, home.clone(), home.clone(), &term);
    publisher.set_allow_panel_file_fetch(true);

    let (mut away, caps) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-away",
        "",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_DISCARD_V1],
    );
    assert!(caps.iter().any(|c| c == CAPABILITY_PANEL_FILE_DISCARD_V1));
    let (mut viewer, _) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-view",
        "",
        DeviceRole::ViewAndApprove,
        &[CAPABILITY_PANEL_FILE_DISCARD_V1],
    );

    let png = b"\x89PNG\r\n\x1a\n12345678";
    send_frame(
        &mut away,
        EnvelopePayload::PanelFileUpload(png_chunk("node-home", 1, png, png.len() as u64, true)),
    );
    let EnvelopePayload::PanelFileUploadReply(up) =
        read_matching(&mut away, |p| matches!(p, EnvelopePayload::PanelFileUploadReply(_)))
    else {
        unreachable!();
    };
    assert_eq!(up.outcome, PanelFileOutcome::Ok as i32);
    let saved = PathBuf::from(&up.saved_path);
    assert!(saved.is_file());

    assert_eq!(
        discard_path(&mut viewer, "node-home", 1, up.saved_path.clone()),
        PanelFileDiscardOutcome::Refused
    );
    publisher.set_allow_panel_file_fetch(false);
    assert_eq!(
        discard_path(&mut away, "node-home", 2, up.saved_path.clone()),
        PanelFileDiscardOutcome::Disabled
    );
    publisher.set_allow_panel_file_fetch(true);

    let outside = home.join("project/keep.png");
    fs::write(&outside, png).expect("outside");
    assert_eq!(
        discard_path(&mut away, "node-home", 3, outside.to_string_lossy().into_owned()),
        PanelFileDiscardOutcome::Refused
    );
    assert!(outside.is_file());

    assert_eq!(
        discard_path(&mut away, "node-home", 4, up.saved_path.clone()),
        PanelFileDiscardOutcome::Deleted
    );
    assert!(!saved.exists());
    assert_eq!(
        discard_path(&mut away, "node-home", 5, up.saved_path),
        PanelFileDiscardOutcome::NotFound
    );
    assert!(publisher.shutdown(Duration::from_secs(5)));
}

fn assert_legacy_home_receives_no_discard(hub: &horizon_hub::HubHandle, url: &str, away: &mut TransferSocket) {
    let (mut old_node, old_caps) = connect_ws_with_caps(
        hub,
        url,
        "dev-old-node",
        "node-legacy",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1],
    );
    assert!(!old_caps.iter().any(|c| c == CAPABILITY_PANEL_FILE_DISCARD_V1));
    assert_eq!(
        discard_path(away, "node-legacy", 30, "/tmp/any.png"),
        PanelFileDiscardOutcome::Unavailable
    );
    if let tungstenite::stream::MaybeTlsStream::Plain(stream) = old_node.get_ref() {
        stream
            .set_read_timeout(Some(Duration::from_millis(120)))
            .expect("timeout");
    }
    loop {
        match old_node.read() {
            Ok(Message::Binary(bytes)) => {
                let payload = decode_and_sanitize_envelope(&bytes).expect("decode").payload;
                assert!(
                    !matches!(payload, Some(EnvelopePayload::PanelFileDiscard(_))),
                    "legacy home must not receive PanelFileDiscard, got {payload:?}"
                );
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) =>
            {
                break;
            }
            Err(other) => panic!("unexpected error on legacy home: {other:?}"),
        }
    }
}

#[test]
fn sync_discard_cancels_in_progress_disconnect_and_legacy_home() {
    let tmp = TempDir::new().expect("tmp");
    let mut cfg = HubConfig::new(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        tmp.path().join("hub.sqlite"),
    );
    cfg.panel_file_max_requests_per_window = 32;
    let hub = start_hub(&cfg).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let (mut away, _) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-disc-away",
        "",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_DISCARD_V1],
    );
    let (mut node, _) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-disc-node",
        "node-cap",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_DISCARD_V1],
    );

    send_frame(
        &mut away,
        EnvelopePayload::PanelFileUpload(png_chunk("node-cap", 10, b"\x89PNG\r\n\x1a\n", 16, false)),
    );
    let EnvelopePayload::PanelFileUpload(node_chunk) =
        read_matching(&mut node, |p| matches!(p, EnvelopePayload::PanelFileUpload(_)))
    else {
        unreachable!();
    };
    send_frame(
        &mut away,
        EnvelopePayload::PanelFileDiscard(PanelFileDiscard {
            node_id: "node-cap".into(),
            panel_id: "panel-1".into(),
            request_id: 11,
            saved_path: String::new(),
            upload_request_id: 10,
        }),
    );
    let EnvelopePayload::PanelFileDiscard(node_cancel) =
        read_matching(&mut node, |p| matches!(p, EnvelopePayload::PanelFileDiscard(_)))
    else {
        unreachable!();
    };
    assert_eq!(node_cancel.upload_request_id, node_chunk.request_id);
    send_frame(
        &mut node,
        EnvelopePayload::PanelFileDiscardReply(horizon_sync_protocol::discard_reply(
            &node_cancel,
            PanelFileDiscardOutcome::Deleted,
        )),
    );
    let EnvelopePayload::PanelFileDiscardReply(r) =
        read_matching(&mut away, |p| matches!(p, EnvelopePayload::PanelFileDiscardReply(_)))
    else {
        unreachable!();
    };
    assert_eq!((r.request_id, r.outcome), (11, PanelFileDiscardOutcome::Deleted as i32));

    let (mut away2, _) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-disc-away2",
        "",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_DISCARD_V1],
    );
    send_frame(
        &mut away2,
        EnvelopePayload::PanelFileUpload(png_chunk("node-cap", 20, b"\x89PNG\r\n\x1a\n", 16, false)),
    );
    let EnvelopePayload::PanelFileUpload(node_chunk2) =
        read_matching(&mut node, |p| matches!(p, EnvelopePayload::PanelFileUpload(_)))
    else {
        unreachable!();
    };
    let _ = away2.close(None);
    drop(away2);
    let EnvelopePayload::PanelFileDiscard(auto_cancel) =
        read_matching(&mut node, |p| matches!(p, EnvelopePayload::PanelFileDiscard(_)))
    else {
        unreachable!();
    };
    assert_eq!(auto_cancel.upload_request_id, node_chunk2.request_id);

    assert_legacy_home_receives_no_discard(&hub, &url, &mut away);
}

fn png_chunk_seq(node_id: &str, request_id: u64, seq: u32, data: &[u8], total_size: u64, last: bool) -> PanelFileChunk {
    PanelFileChunk {
        node_id: node_id.into(),
        panel_id: "panel-1".into(),
        request_id,
        seq,
        total_size,
        media_type: "image/png".into(),
        data: data.to_vec(),
        last,
        outcome: PanelFileOutcome::Ok as i32,
        detail: String::new(),
        file_name: String::new(),
    }
}

fn assert_no_matching_within(
    socket: &mut TransferSocket,
    dur: Duration,
    mut forbidden: impl FnMut(&EnvelopePayload) -> bool,
) {
    if let tungstenite::stream::MaybeTlsStream::Plain(stream) = socket.get_ref() {
        stream.set_read_timeout(Some(dur)).expect("timeout");
    }
    let deadline = Instant::now() + dur;
    while Instant::now() < deadline {
        match socket.read() {
            Ok(Message::Binary(bytes)) => {
                let payload = decode_and_sanitize_envelope(&bytes)
                    .expect("decode")
                    .payload
                    .expect("payload");
                assert!(!forbidden(&payload), "unexpected frame: {payload:?}");
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) =>
            {
                break;
            }
            Err(other) => panic!("unexpected read error: {other:?}"),
        }
    }
    if let tungstenite::stream::MaybeTlsStream::Plain(stream) = socket.get_ref() {
        stream.set_read_timeout(Some(Duration::from_secs(10))).expect("timeout");
    }
}

#[test]
fn sync_discard_final_chunk_race_deletes_saved_file_and_replies_deleted() {
    let tmp = TempDir::new().expect("tmp");
    let upload_dir = tmp.path().join("uploads");
    fs::create_dir_all(&upload_dir).expect("upload dir");
    let mut cfg = HubConfig::new(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        tmp.path().join("hub.sqlite"),
    );
    cfg.panel_file_max_requests_per_window = 32;
    let hub = start_hub(&cfg).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let (mut away, _) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-race-away",
        "",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_DISCARD_V1],
    );
    let (mut node, _) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-race-node",
        "node-race",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_DISCARD_V1],
    );

    // 1. Device sends final chunk; home saves file to disk before replying.
    let bytes = b"\x89PNG\r\n\x1a\nfinal-race-body";
    send_frame(
        &mut away,
        EnvelopePayload::PanelFileUpload(png_chunk("node-race", 50, bytes, bytes.len() as u64, true)),
    );
    let EnvelopePayload::PanelFileUpload(node_chunk) =
        read_matching(&mut node, |p| matches!(p, EnvelopePayload::PanelFileUpload(_)))
    else {
        unreachable!();
    };
    let saved_file = upload_dir.join("upload-race-1.png");
    fs::write(&saved_file, bytes).expect("save file");
    let saved_path = saved_file.to_string_lossy().into_owned();

    // 2. Device cancels by upload_request_id BEFORE home sends PanelFileUploadReply.
    send_frame(
        &mut away,
        EnvelopePayload::PanelFileDiscard(PanelFileDiscard {
            node_id: "node-race".into(),
            panel_id: "panel-1".into(),
            request_id: 51,
            saved_path: String::new(),
            upload_request_id: 50,
        }),
    );
    // Hub keeps the relay in cancel-pending state and does not send an upload_request_id cancel.
    assert_no_matching_within(&mut node, Duration::from_millis(80), |p| {
        matches!(p, EnvelopePayload::PanelFileDiscard(_))
    });

    // 3. Home replies with saved_path; hub turns it into a saved-path PanelFileDiscard.
    send_frame(
        &mut node,
        EnvelopePayload::PanelFileUploadReply(upload_reply(&node_chunk, PanelFileOutcome::Ok, saved_path.clone())),
    );
    let EnvelopePayload::PanelFileDiscard(hub_delete) =
        read_matching(&mut node, |p| matches!(p, EnvelopePayload::PanelFileDiscard(_)))
    else {
        unreachable!();
    };
    assert_eq!(hub_delete.upload_request_id, 0);
    assert_eq!(hub_delete.saved_path, saved_path);
    fs::remove_file(&saved_file).expect("delete saved file");
    send_frame(
        &mut node,
        EnvelopePayload::PanelFileDiscardReply(horizon_sync_protocol::discard_reply(
            &hub_delete,
            PanelFileDiscardOutcome::Deleted,
        )),
    );

    // 4. Device receives DELETED for its discard request and NO PanelFileUploadReply with saved_path.
    let EnvelopePayload::PanelFileDiscardReply(reply) = read_matching(&mut away, |p| {
        assert!(
            !matches!(p, EnvelopePayload::PanelFileUploadReply(_)),
            "device must not receive upload reply after cancelling: {p:?}"
        );
        matches!(p, EnvelopePayload::PanelFileDiscardReply(_))
    }) else {
        unreachable!();
    };
    assert_eq!(
        (reply.request_id, reply.outcome),
        (51, PanelFileDiscardOutcome::Deleted as i32)
    );
    assert!(!saved_file.exists());
    assert_eq!(fs::read_dir(&upload_dir).expect("dir").count(), 0);
    assert_final_chunk_race_non_ok_reply(&mut away, &mut node, bytes);
}

fn assert_final_chunk_race_non_ok_reply(away: &mut TransferSocket, node: &mut TransferSocket, bytes: &[u8]) {
    send_frame(
        away,
        EnvelopePayload::PanelFileUpload(png_chunk("node-race", 60, bytes, bytes.len() as u64, true)),
    );
    let EnvelopePayload::PanelFileUpload(node_chunk2) =
        read_matching(node, |p| matches!(p, EnvelopePayload::PanelFileUpload(_)))
    else {
        unreachable!();
    };
    send_frame(
        away,
        EnvelopePayload::PanelFileDiscard(PanelFileDiscard {
            node_id: "node-race".into(),
            panel_id: "panel-1".into(),
            request_id: 61,
            saved_path: String::new(),
            upload_request_id: 60,
        }),
    );
    assert_no_matching_within(node, Duration::from_millis(80), |p| {
        matches!(p, EnvelopePayload::PanelFileDiscard(_))
    });
    send_frame(
        node,
        EnvelopePayload::PanelFileUploadReply(upload_reply(&node_chunk2, PanelFileOutcome::Disabled, String::new())),
    );
    let EnvelopePayload::PanelFileDiscardReply(reply2) = read_matching(away, |p| {
        assert!(!matches!(p, EnvelopePayload::PanelFileUploadReply(_)));
        matches!(p, EnvelopePayload::PanelFileDiscardReply(_))
    }) else {
        unreachable!();
    };
    assert_eq!(
        (reply2.request_id, reply2.outcome),
        (61, PanelFileDiscardOutcome::Disabled as i32)
    );
    assert_no_matching_within(node, Duration::from_millis(80), |p| {
        matches!(p, EnvelopePayload::PanelFileDiscard(_))
    });
}

#[test]
fn sync_discard_final_chunk_disconnect_deletes_saved_file() {
    let tmp = TempDir::new().expect("tmp");
    let upload_dir = tmp.path().join("uploads");
    fs::create_dir_all(&upload_dir).expect("upload dir");
    let mut cfg = HubConfig::new(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        tmp.path().join("hub.sqlite"),
    );
    cfg.panel_file_max_requests_per_window = 32;
    let hub = start_hub(&cfg).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let (mut away, _) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-disc-final",
        "",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_DISCARD_V1],
    );
    let (mut node, _) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-disc-final-node",
        "node-disc-final",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_DISCARD_V1],
    );

    let bytes = b"\x89PNG\r\n\x1a\ndisconnect-final";
    send_frame(
        &mut away,
        EnvelopePayload::PanelFileUpload(png_chunk("node-disc-final", 70, bytes, bytes.len() as u64, true)),
    );
    let EnvelopePayload::PanelFileUpload(node_chunk) =
        read_matching(&mut node, |p| matches!(p, EnvelopePayload::PanelFileUpload(_)))
    else {
        unreachable!();
    };
    let saved_file = upload_dir.join("upload-disc-final.png");
    fs::write(&saved_file, bytes).expect("save file");
    let saved_path = saved_file.to_string_lossy().into_owned();

    // Device disconnects after final chunk was forwarded, before home replies.
    let _ = away.close(None);
    drop(away);
    assert!(wait_until(Duration::from_secs(2), || {
        hub.online_device_count_excluding("dev-disc-final-node") == 0
    }));

    // Home replies with saved_path; hub sends a hub-initiated saved-path PanelFileDiscard.
    send_frame(
        &mut node,
        EnvelopePayload::PanelFileUploadReply(upload_reply(&node_chunk, PanelFileOutcome::Ok, saved_path.clone())),
    );
    let EnvelopePayload::PanelFileDiscard(hub_delete) =
        read_matching(&mut node, |p| matches!(p, EnvelopePayload::PanelFileDiscard(_)))
    else {
        unreachable!();
    };
    assert_eq!(hub_delete.upload_request_id, 0);
    assert_eq!(hub_delete.saved_path, saved_path);
    fs::remove_file(&saved_file).expect("delete file");
    send_frame(
        &mut node,
        EnvelopePayload::PanelFileDiscardReply(horizon_sync_protocol::discard_reply(
            &hub_delete,
            PanelFileDiscardOutcome::Deleted,
        )),
    );
    assert!(!saved_file.exists());
    assert_eq!(fs::read_dir(&upload_dir).expect("dir").count(), 0);
}

/// A hub, an away device and a home. The home holds the complete upload 80 without an answer, and
/// the away device discards that upload with request 81.
struct UnansweredDiscard {
    away: TransferSocket,
    node: TransferSocket,
    _hub: horizon_hub::HubHandle,
    _tmp: TempDir,
}

impl UnansweredDiscard {
    /// `limit` is the time after which the hub ends an unanswered request.
    fn start(limit: Duration) -> Self {
        let tmp = TempDir::new().expect("tmp");
        let mut cfg = HubConfig::new(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            tmp.path().join("hub.sqlite"),
        );
        cfg.panel_file_timeout = limit;
        cfg.flush_interval = Duration::from_millis(40);
        let hub = start_hub(&cfg).expect("hub");
        let url = format!("ws://{}/sync", hub.local_addr());
        let caps = [CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_DISCARD_V1];
        let (mut away, _) = connect_ws_with_caps(&hub, &url, "dev-to-away", "", DeviceRole::Full, &caps);
        let (mut node, _) = connect_ws_with_caps(&hub, &url, "dev-to-node", "node-to", DeviceRole::Full, &caps);

        let bytes = b"\x89PNG\r\n\x1a\nfinal-body";
        send_frame(
            &mut away,
            EnvelopePayload::PanelFileUpload(png_chunk("node-to", 80, bytes, bytes.len() as u64, true)),
        );
        let _ = read_matching(&mut node, |p| matches!(p, EnvelopePayload::PanelFileUpload(_)));
        send_frame(
            &mut away,
            EnvelopePayload::PanelFileDiscard(PanelFileDiscard {
                node_id: "node-to".into(),
                panel_id: "panel-1".into(),
                request_id: 81,
                saved_path: String::new(),
                upload_request_id: 80,
            }),
        );
        Self {
            away,
            node,
            _hub: hub,
            _tmp: tmp,
        }
    }
}

/// Checks that the away device gets `outcome` for discard 81 and no answer for the upload.
fn assert_discard_outcome(away: &mut TransferSocket, outcome: PanelFileDiscardOutcome) {
    let EnvelopePayload::PanelFileDiscardReply(reply) = read_matching(away, |p| {
        assert!(!matches!(p, EnvelopePayload::PanelFileUploadReply(_)));
        matches!(p, EnvelopePayload::PanelFileDiscardReply(_))
    }) else {
        unreachable!();
    };
    assert_eq!((reply.request_id, reply.outcome), (81, outcome as i32));
}

#[test]
fn sync_discard_final_chunk_timeout() {
    // The discard must reach the hub before this limit, or the upload ends first.
    let mut discard = UnansweredDiscard::start(Duration::from_secs(1));
    assert_discard_outcome(&mut discard.away, PanelFileDiscardOutcome::TimedOut);
}

#[test]
fn sync_discard_final_chunk_node_offline() {
    // The limit is longer than the read timeout of the sockets, so it cannot give the outcome.
    let mut discard = UnansweredDiscard::start(Duration::from_secs(30));
    // The hub reads a connection in order, so its answer to a ping shows that it has the discard.
    send_frame(
        &mut discard.away,
        EnvelopePayload::Ping(Ping {
            seq: 1,
            sent_at_ms: 1,
            node_health: None,
        }),
    );
    let _ = read_matching(&mut discard.away, |p| matches!(p, EnvelopePayload::Pong(_)));
    assert_no_matching_within(&mut discard.node, Duration::from_millis(60), |p| {
        matches!(p, EnvelopePayload::PanelFileDiscard(_))
    });
    let _ = discard.node.close(None);
    drop(discard.node);
    assert_discard_outcome(&mut discard.away, PanelFileDiscardOutcome::Unavailable);
}

#[test]
fn sync_discard_with_upload_window_cancels_in_flight_and_buffered_chunks() {
    let tmp = TempDir::new().expect("tmp");
    let upload_dir = tmp.path().join("uploads");
    fs::create_dir_all(&upload_dir).expect("upload dir");
    let mut cfg = HubConfig::new(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        tmp.path().join("hub.sqlite"),
    );
    cfg.panel_file_max_requests_per_window = 32;
    let hub = start_hub(&cfg).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let (mut away, away_caps) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-win-away",
        "",
        DeviceRole::Full,
        &[
            CAPABILITY_PANEL_FILE_TRANSFER_V1,
            CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1,
            CAPABILITY_PANEL_FILE_DISCARD_V1,
        ],
    );
    assert!(away_caps.iter().any(|c| c == CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1));
    let (mut node, _) = connect_ws_with_caps(
        &hub,
        &url,
        "dev-win-node",
        "node-win",
        DeviceRole::Full,
        &[
            CAPABILITY_PANEL_FILE_TRANSFER_V1,
            CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1,
            CAPABILITY_PANEL_FILE_DISCARD_V1,
        ],
    );

    assert_window_mid_upload_cancel(&mut away, &mut node);
    assert_window_final_chunk_race(&mut away, &mut node, &upload_dir);
    assert_window_buffered_chunks_dropped_for_legacy_home(&hub, &url, &mut away);
}

fn assert_window_mid_upload_cancel(away: &mut TransferSocket, node: &mut TransferSocket) {
    let (c0, c1, c2) = (b"\x89PNG\r\n\x1a\n", b"chunk-01", b"chunk-02");
    let total_4 = (c0.len() + c1.len() + c2.len() + 8) as u64;
    for (seq, data) in [(0u32, c0.as_slice()), (1, c1.as_slice()), (2, c2.as_slice())] {
        send_frame(
            away,
            EnvelopePayload::PanelFileUpload(png_chunk_seq("node-win", 100, seq, data, total_4, false)),
        );
    }
    let mut node_chunks = Vec::new();
    for expected_seq in 0..3u32 {
        let EnvelopePayload::PanelFileUpload(nc) =
            read_matching(node, |p| matches!(p, EnvelopePayload::PanelFileUpload(_)))
        else {
            unreachable!();
        };
        assert_eq!(nc.seq, expected_seq);
        node_chunks.push(nc);
    }
    send_frame(
        away,
        EnvelopePayload::PanelFileDiscard(PanelFileDiscard {
            node_id: "node-win".into(),
            panel_id: "panel-1".into(),
            request_id: 101,
            saved_path: String::new(),
            upload_request_id: 100,
        }),
    );
    let EnvelopePayload::PanelFileDiscard(cancel_mid) =
        read_matching(node, |p| matches!(p, EnvelopePayload::PanelFileDiscard(_)))
    else {
        unreachable!();
    };
    assert_eq!(cancel_mid.upload_request_id, node_chunks[0].request_id);
    send_frame(
        node,
        EnvelopePayload::PanelFileUploadReply(upload_reply(&node_chunks[0], PanelFileOutcome::Ok, String::new())),
    );
    send_frame(
        node,
        EnvelopePayload::PanelFileDiscardReply(horizon_sync_protocol::discard_reply(
            &cancel_mid,
            PanelFileDiscardOutcome::Deleted,
        )),
    );
    let EnvelopePayload::PanelFileDiscardReply(mid_reply) = read_matching(away, |p| {
        assert!(!matches!(p, EnvelopePayload::PanelFileUploadReply(_)));
        matches!(p, EnvelopePayload::PanelFileDiscardReply(_))
    }) else {
        unreachable!();
    };
    assert_eq!(
        (mid_reply.request_id, mid_reply.outcome),
        (101, PanelFileDiscardOutcome::Deleted as i32)
    );
}

fn assert_window_final_chunk_race(away: &mut TransferSocket, node: &mut TransferSocket, upload_dir: &std::path::Path) {
    let (c0, c1, c2) = (b"\x89PNG\r\n\x1a\n", b"chunk-01", b"chunk-02");
    let total_3 = (c0.len() + c1.len() + c2.len()) as u64;
    for (seq, data, last) in [
        (0u32, c0.as_slice(), false),
        (1, c1.as_slice(), false),
        (2, c2.as_slice(), true),
    ] {
        send_frame(
            away,
            EnvelopePayload::PanelFileUpload(png_chunk_seq("node-win", 110, seq, data, total_3, last)),
        );
    }
    let mut final_chunks = Vec::new();
    for expected_seq in 0..3u32 {
        let EnvelopePayload::PanelFileUpload(nc) =
            read_matching(node, |p| matches!(p, EnvelopePayload::PanelFileUpload(_)))
        else {
            unreachable!();
        };
        assert_eq!(nc.seq, expected_seq);
        final_chunks.push(nc);
    }
    let saved_file = upload_dir.join("upload-win-final.png");
    fs::write(&saved_file, [c0.as_slice(), c1.as_slice(), c2.as_slice()].concat()).expect("save");
    let saved_path = saved_file.to_string_lossy().into_owned();

    send_frame(
        away,
        EnvelopePayload::PanelFileDiscard(PanelFileDiscard {
            node_id: "node-win".into(),
            panel_id: "panel-1".into(),
            request_id: 111,
            saved_path: String::new(),
            upload_request_id: 110,
        }),
    );
    assert_no_matching_within(node, Duration::from_millis(80), |p| {
        matches!(p, EnvelopePayload::PanelFileDiscard(_))
    });
    send_frame(
        node,
        EnvelopePayload::PanelFileUploadReply(upload_reply(&final_chunks[0], PanelFileOutcome::Ok, String::new())),
    );
    send_frame(
        node,
        EnvelopePayload::PanelFileUploadReply(upload_reply(&final_chunks[1], PanelFileOutcome::Ok, String::new())),
    );
    send_frame(
        node,
        EnvelopePayload::PanelFileUploadReply(upload_reply(&final_chunks[2], PanelFileOutcome::Ok, saved_path.clone())),
    );
    let EnvelopePayload::PanelFileDiscard(win_delete) =
        read_matching(node, |p| matches!(p, EnvelopePayload::PanelFileDiscard(_)))
    else {
        unreachable!();
    };
    assert_eq!(win_delete.upload_request_id, 0);
    assert_eq!(win_delete.saved_path, saved_path);
    fs::remove_file(&saved_file).expect("delete");
    send_frame(
        node,
        EnvelopePayload::PanelFileDiscardReply(horizon_sync_protocol::discard_reply(
            &win_delete,
            PanelFileDiscardOutcome::Deleted,
        )),
    );
    let EnvelopePayload::PanelFileDiscardReply(win_reply) = read_matching(away, |p| {
        assert!(!matches!(p, EnvelopePayload::PanelFileUploadReply(_)));
        matches!(p, EnvelopePayload::PanelFileDiscardReply(_))
    }) else {
        unreachable!();
    };
    assert_eq!(
        (win_reply.request_id, win_reply.outcome),
        (111, PanelFileDiscardOutcome::Deleted as i32)
    );
    assert!(!saved_file.exists());
}

fn assert_window_buffered_chunks_dropped_for_legacy_home(
    hub: &horizon_hub::HubHandle,
    url: &str,
    away: &mut TransferSocket,
) {
    let (c0, c1, c2) = (b"\x89PNG\r\n\x1a\n", b"chunk-01", b"chunk-02");
    let total_3 = (c0.len() + c1.len() + c2.len()) as u64;
    let (mut old_win_node, _) = connect_ws_with_caps(
        hub,
        url,
        "dev-nowin-node",
        "node-nowin",
        DeviceRole::Full,
        &[CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_DISCARD_V1],
    );
    for (seq, data, last) in [
        (0u32, c0.as_slice(), false),
        (1, c1.as_slice(), false),
        (2, c2.as_slice(), true),
    ] {
        send_frame(
            away,
            EnvelopePayload::PanelFileUpload(png_chunk_seq("node-nowin", 120, seq, data, total_3, last)),
        );
    }
    let EnvelopePayload::PanelFileUpload(first_only) =
        read_matching(&mut old_win_node, |p| matches!(p, EnvelopePayload::PanelFileUpload(_)))
    else {
        unreachable!();
    };
    assert_eq!(first_only.seq, 0);
    send_frame(
        away,
        EnvelopePayload::PanelFileDiscard(PanelFileDiscard {
            node_id: "node-nowin".into(),
            panel_id: "panel-1".into(),
            request_id: 121,
            saved_path: String::new(),
            upload_request_id: 120,
        }),
    );
    let EnvelopePayload::PanelFileDiscard(buffered_cancel) = read_matching(&mut old_win_node, |p| {
        assert!(
            !matches!(p, EnvelopePayload::PanelFileUpload(_)),
            "buffered chunks must be dropped on cancel: {p:?}"
        );
        matches!(p, EnvelopePayload::PanelFileDiscard(_))
    }) else {
        unreachable!();
    };
    assert_eq!(buffered_cancel.upload_request_id, first_only.request_id);
    send_frame(
        &mut old_win_node,
        EnvelopePayload::PanelFileDiscardReply(horizon_sync_protocol::discard_reply(
            &buffered_cancel,
            PanelFileDiscardOutcome::Deleted,
        )),
    );
    let EnvelopePayload::PanelFileDiscardReply(buf_reply) =
        read_matching(away, |p| matches!(p, EnvelopePayload::PanelFileDiscardReply(_)))
    else {
        unreachable!();
    };
    assert_eq!(
        (buf_reply.request_id, buf_reply.outcome),
        (121, PanelFileDiscardOutcome::Deleted as i32)
    );
}
