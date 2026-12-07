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
    CAPABILITY_PANEL_FILE_DISCARD_V1, CAPABILITY_PANEL_FILE_TRANSFER_V1, DeviceRole, EnvelopePayload, Hello,
    PROTOCOL_VERSION, PanelFileChunk, PanelFileDiscard, PanelFileDiscardOutcome, PanelFileOutcome, SyncEnvelope,
    decode_and_sanitize_envelope, encode_envelope,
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
