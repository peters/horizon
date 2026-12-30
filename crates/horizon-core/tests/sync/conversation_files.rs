//! Three-party integration tests for `conversation-files-v1`:
//! home publisher + hub relay + away subscriber in one process, with real files in a temp folder.

use std::io::Cursor;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    ConversationFileEvent, ConversationFileFetchError, ConversationFileFetchHandle, ConversationFileFetchRequest,
    RemoteConversationStatus, SyncDeviceRole, SyncNodeCatalog, SyncPanelKind, SyncPanelRef, SyncPanelRegistration,
    SyncPublisher, SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{Terminal, TerminalSpawnOptions};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_FILES_V1, CAPABILITY_CONVERSATION_PICTURES_V1,
    CAPABILITY_CONVERSATION_V1, ConversationFileChunk, ConversationFileOutcome, EnvelopePayload, Hello,
    MAX_CONVERSATION_FILE_BYTES, NodePublish, PROTOCOL_VERSION, PanelSummary, SyncEnvelope, WorkspaceSummary,
    decode_and_sanitize_envelope, encode_envelope, find_embed_index_in_block,
};
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use tempfile::tempdir;
use tungstenite::Message;
use tungstenite::client::IntoClientRequest;

type RawWs = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;

fn write_png(path: &std::path::Path) {
    let img = DynamicImage::ImageRgba8(RgbaImage::from_pixel(32, 32, Rgba([40, 150, 220, 255])));
    let mut bytes = Cursor::new(Vec::new());
    img.write_to(&mut bytes, ImageFormat::Png).expect("encode png");
    std::fs::write(path, bytes.into_inner()).expect("write png");
}

fn wait_until<T>(timeout: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(val) = check() {
            return val;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!("timed out waiting for condition");
}

fn wait_for_panel_published(subscriber: &SyncSubscriber, node_id: &str, panel_id: &str) {
    wait_until(Duration::from_secs(5), || {
        subscriber
            .board_summary()
            .is_some_and(|b| b.panels.iter().any(|p| p.node_id == node_id && p.panel_id == panel_id))
            .then_some(())
    });
}

fn spawn_terminal_with_sent_files(cwd: &std::path::Path) -> Terminal {
    let script = concat!(
        "printf '❯ send the files\\r\\n\\r\\n",
        "● Here are the files:\\r\\n",
        "› [file] tide-pool-notes.txt (1 KB)\\r\\n",
        "› [file] empty.txt (0 B)\\r\\n",
        "› [file] bundle.bin (600 KB)\\r\\n",
        "› [file] missing.txt (1 KB)\\r\\n",
        "› [file] folder.txt (1 KB)\\r\\n",
        "![diagram](diagram.png)\\r\\n'; ",
        "sleep 30"
    );
    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        cwd: Some(cwd.to_path_buf()),
        rows: 40,
        cols: 120,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 4_000,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn terminal")
}

fn find_asset_location(
    subscriber: &SyncSubscriber,
    node_id: &str,
    panel_id: &str,
    asset: &str,
) -> Option<(u64, u64, u64, u32)> {
    let snap = subscriber.remote_conversation(node_id, panel_id)?;
    let RemoteConversationStatus::Document(doc) = snap.status else {
        return None;
    };
    for block in &doc.blocks {
        if let Some(idx) = find_embed_index_in_block(block, &horizon_conversation::AssetRef::new(asset)) {
            return Some((snap.stream_epoch, doc.revision, block.id.line(), idx));
        }
    }
    None
}

fn collect_transfer(handle: &ConversationFileFetchHandle) -> Result<(u64, Vec<u8>), ConversationFileFetchError> {
    let mut started_size = None;
    let mut bytes = Vec::new();
    loop {
        let ev = handle
            .recv_timeout(Duration::from_secs(10))
            .expect("expected transfer event");
        match ev {
            ConversationFileEvent::Started { total_size } => {
                assert!(started_size.is_none(), "duplicate Started event");
                started_size = Some(total_size);
            }
            ConversationFileEvent::Chunk(chunk) => {
                assert!(started_size.is_some(), "Chunk before Started");
                bytes.extend_from_slice(&chunk);
            }
            ConversationFileEvent::Finished => {
                let total = started_size.expect("Finished before Started");
                assert_eq!(bytes.len() as u64, total);
                return Ok((total, bytes));
            }
            ConversationFileEvent::Failed(err) => return Err(err),
        }
    }
}

pub(super) fn connect_raw_home(
    ws_url: &str,
    token: &str,
    device_id: &str,
    node_id: &str,
    capabilities: Vec<String>,
) -> RawWs {
    let mut req = ws_url.into_client_request().expect("ws req");
    req.headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().expect("auth hdr"));
    let (mut ws, _) = tungstenite::connect(req).expect("connect raw home");
    let hello = SyncEnvelope {
        payload: Some(EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: device_id.into(),
            node_id: node_id.into(),
            display_name: "Raw Home".into(),
            color_idx: 0,
            role: SyncDeviceRole::Full as i32,
            capabilities,
            known_store_id: String::new(),
            client_software: "test".into(),
            client_version: "0".into(),
            ..Default::default()
        })),
    };
    ws.send(Message::Binary(encode_envelope(&hello).expect("enc").into()))
        .expect("send hello");
    let Message::Binary(bytes) = ws.read().expect("read welcome") else {
        panic!("expected binary Welcome");
    };
    let env = decode_and_sanitize_envelope(&bytes).expect("decode welcome");
    assert!(matches!(env.payload, Some(EnvelopePayload::Welcome(_))));

    let publish = SyncEnvelope {
        payload: Some(EnvelopePayload::NodePublish(NodePublish {
            node_id: node_id.into(),
            catalog_rev: 1,
            workspaces: vec![WorkspaceSummary {
                node_id: node_id.into(),
                workspace_id: "ws-1".into(),
                name: "Work".into(),
                ..Default::default()
            }],
            panels: vec![PanelSummary {
                node_id: node_id.into(),
                panel_id: "panel-1".into(),
                workspace_id: "ws-1".into(),
                name: "Agent".into(),
                kind: SyncPanelKind::Claude as i32,
                ..Default::default()
            }],
            ..Default::default()
        })),
    };
    ws.send(Message::Binary(encode_envelope(&publish).expect("enc").into()))
        .expect("send publish");
    ws
}

pub(super) fn read_until_payload(
    ws: &mut RawWs,
    timeout: Duration,
    mut pred: impl FnMut(&EnvelopePayload) -> bool,
) -> Option<EnvelopePayload> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let tungstenite::stream::MaybeTlsStream::Plain(tcp) = ws.get_ref() {
            let _ = tcp.set_read_timeout(Some(Duration::from_millis(50)));
        }
        match ws.read() {
            Ok(Message::Binary(b)) => {
                if let Ok(env) = decode_and_sanitize_envelope(&b)
                    && let Some(p) = env.payload
                    && pred(&p)
                {
                    return Some(p);
                }
            }
            Err(tungstenite::Error::Io(ref e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Ok(Message::Close(_)) | Err(_) => return None,
            _ => {}
        }
    }
    None
}

fn start_subscriber(
    ws_url: &str,
    token: &str,
    cache_path: std::path::PathBuf,
    device_id: &str,
    role: SyncDeviceRole,
) -> SyncSubscriber {
    let mut cfg = SyncSubscriberConfig::new(
        ws_url,
        SyncSubscriberAuth::bearer(token),
        cache_path,
        device_id,
        device_id,
        role,
    );
    cfg.poll_interval = Duration::from_millis(15);
    cfg.enable_conversation_sync = true;
    SyncSubscriber::start(cfg).expect("start subscriber")
}

struct SentFileIndices {
    epoch: u64,
    rev: u64,
    block_id: u64,
    notes: u32,
    empty: u32,
    bundle: u32,
    missing: u32,
    folder: u32,
    diagram: u32,
}

impl SentFileIndices {
    fn req(&self, embed_index: u32, max_bytes: u64) -> ConversationFileFetchRequest {
        ConversationFileFetchRequest {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            stream_epoch: self.epoch,
            revision: self.rev,
            block_id: self.block_id,
            embed_index,
            max_bytes,
        }
    }
}

fn assert_happy_transfers(subscriber: &SyncSubscriber, idx: &SentFileIndices, small_bytes: &[u8], multi_bytes: &[u8]) {
    // Small file.
    let h = subscriber
        .request_conversation_file(idx.req(idx.notes, MAX_CONVERSATION_FILE_BYTES))
        .expect("request small");
    let (total, got) = collect_transfer(&h).expect("small transfer");
    assert_eq!(total, small_bytes.len() as u64);
    assert_eq!(got, small_bytes);

    // Exact max_bytes boundary.
    let h = subscriber
        .request_conversation_file(idx.req(idx.notes, small_bytes.len() as u64))
        .expect("request exact limit");
    let (total, got) = collect_transfer(&h).expect("exact limit transfer");
    assert_eq!(total, small_bytes.len() as u64);
    assert_eq!(got, small_bytes);

    // Empty file (Started { total_size: 0 }, Finished, no Chunk).
    let h = subscriber
        .request_conversation_file(idx.req(idx.empty, MAX_CONVERSATION_FILE_BYTES))
        .expect("request empty");
    assert_eq!(
        h.recv_timeout(Duration::from_secs(5)),
        Some(ConversationFileEvent::Started { total_size: 0 })
    );
    assert_eq!(
        h.recv_timeout(Duration::from_secs(5)),
        Some(ConversationFileEvent::Finished)
    );

    // Multi-chunk file (600 KiB in parts that grow from 64 KiB).
    let h = subscriber
        .request_conversation_file(idx.req(idx.bundle, MAX_CONVERSATION_FILE_BYTES))
        .expect("request multi");
    let (total, got) = collect_transfer(&h).expect("multi transfer");
    assert_eq!(total, multi_bytes.len() as u64);
    assert_eq!(got, multi_bytes);
    assert_eq!(h.progress(), (multi_bytes.len() as u64, multi_bytes.len() as u64));
}

fn assert_refusals_and_cancel(
    subscriber: &SyncSubscriber,
    idx: &SentFileIndices,
    small_bytes: &[u8],
    multi_bytes: &[u8],
) {
    // TooLarge with real size.
    let h = subscriber
        .request_conversation_file(idx.req(idx.bundle, 1024))
        .expect("request too large");
    assert_eq!(
        collect_transfer(&h),
        Err(ConversationFileFetchError::TooLarge {
            total_size: multi_bytes.len() as u64,
        })
    );

    // NotASentFile, NotFound (missing file and bad epoch), Refused, NotAllowed.
    let h = subscriber
        .request_conversation_file(idx.req(idx.diagram, MAX_CONVERSATION_FILE_BYTES))
        .expect("request diagram");
    assert_eq!(collect_transfer(&h), Err(ConversationFileFetchError::NotASentFile));

    let h = subscriber
        .request_conversation_file(idx.req(idx.missing, MAX_CONVERSATION_FILE_BYTES))
        .expect("request missing");
    assert_eq!(collect_transfer(&h), Err(ConversationFileFetchError::NotFound));

    let h = subscriber
        .request_conversation_file(idx.req(idx.folder, MAX_CONVERSATION_FILE_BYTES))
        .expect("request folder");
    assert_eq!(collect_transfer(&h), Err(ConversationFileFetchError::Refused));

    let mut bad_epoch = idx.req(idx.notes, MAX_CONVERSATION_FILE_BYTES);
    bad_epoch.stream_epoch = idx.epoch + 99;
    let h = subscriber
        .request_conversation_file(bad_epoch)
        .expect("request bad epoch");
    assert_eq!(collect_transfer(&h), Err(ConversationFileFetchError::NotFound));

    // A request that the wire rules refuse fails before any frame leaves the device.
    assert_eq!(
        subscriber.request_conversation_file(idx.req(idx.notes, 0)).err(),
        Some(ConversationFileFetchError::Protocol)
    );
    let mut no_epoch = idx.req(idx.notes, MAX_CONVERSATION_FILE_BYTES);
    no_epoch.stream_epoch = 0;
    assert_eq!(
        subscriber.request_conversation_file(no_epoch).err(),
        Some(ConversationFileFetchError::Protocol)
    );

    let mut unsub = idx.req(idx.notes, MAX_CONVERSATION_FILE_BYTES);
    unsub.panel_id = "panel-other".into();
    let h = subscriber.request_conversation_file(unsub).expect("request unsub");
    assert_eq!(collect_transfer(&h), Err(ConversationFileFetchError::NotAllowed));

    // Cancel in the middle of a multi-chunk file, then verify slot freed and next transfer succeeds.
    let h = subscriber
        .request_conversation_file(idx.req(idx.bundle, MAX_CONVERSATION_FILE_BYTES))
        .expect("request cancel mid");
    assert_eq!(
        h.recv_timeout(Duration::from_secs(5)),
        Some(ConversationFileEvent::Started {
            total_size: multi_bytes.len() as u64,
        })
    );
    assert!(matches!(
        h.recv_timeout(Duration::from_secs(5)),
        Some(ConversationFileEvent::Chunk(_))
    ));
    h.cancel();
    assert_eq!(
        h.recv_timeout(Duration::from_secs(5)),
        Some(ConversationFileEvent::Failed(ConversationFileFetchError::Cancelled))
    );
    drop(h);

    let h_after = subscriber
        .request_conversation_file(idx.req(idx.notes, MAX_CONVERSATION_FILE_BYTES))
        .expect("request after cancel");
    let (_, got_after) = collect_transfer(&h_after).expect("transfer after cancel");
    assert_eq!(got_after, small_bytes);
}

fn start_home_publisher(ws_url: &str, home_tok: &str, work_dir: &std::path::Path) -> (Terminal, SyncPublisher) {
    let mut term = spawn_terminal_with_sent_files(work_dir);
    let term_handle = term.sync_handle();
    wait_until(Duration::from_secs(5), || {
        let _ = term.process_events();
        term_handle.contains_output_text("diagram.png").then_some(())
    });

    let mut pub_cfg = SyncPublisherConfig::new(ws_url, home_tok, "home-1", "node-1", "Home");
    pub_cfg.poll_interval = Duration::from_millis(15);
    pub_cfg.enable_conversation_sync = true;
    let publisher = SyncPublisher::start(pub_cfg).expect("start publisher");

    let mut reg = SyncPanelRegistration::new(
        "panel-1",
        "ws-1",
        "Claude",
        SyncPanelKind::Claude,
        Some(term.sync_handle()),
    );
    reg.conversation_assets = horizon_core::conversation_assets::PanelConversationAssetSource::local(
        Some(work_dir.to_path_buf()),
        Vec::new(),
    );
    publisher.set_catalog(SyncNodeCatalog {
        workspaces: vec![SyncWorkspaceSummary {
            node_id: "node-1".into(),
            workspace_id: "ws-1".into(),
            name: "Tide Pool".into(),
            cwd: work_dir.to_string_lossy().into_owned(),
            ..SyncWorkspaceSummary::default()
        }],
        panels: vec![reg],
        machines: Vec::new(),
        pending_restart: None,
        desktops: Vec::new(),
    });
    (term, publisher)
}

#[test]
fn sync_conversation_files_end_to_end_transfers_and_refusals() {
    let dir = tempdir().expect("dir");
    let work_dir = dir.path().join("tide-pool");
    std::fs::create_dir_all(&work_dir).expect("mkdir");

    let small_bytes = b"Tide pool observation notes: salinity 35 ppt.\n".to_vec();
    std::fs::write(work_dir.join("tide-pool-notes.txt"), &small_bytes).expect("write small");
    std::fs::write(work_dir.join("empty.txt"), b"").expect("write empty");
    let multi_bytes: Vec<u8> = (0..(600 * 1024usize))
        .map(|i| u8::try_from(i % 251).unwrap_or(0))
        .collect();
    std::fs::write(work_dir.join("bundle.bin"), &multi_bytes).expect("write multi");
    std::fs::create_dir(work_dir.join("folder.txt")).expect("mkdir folder");
    write_png(&work_dir.join("diagram.png"));

    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let ws_url = format!("ws://{}/sync", hub.local_addr());

    let home_tok = hub.with_store(|s| {
        s.issue_device("home-1", "Home", SyncDeviceRole::Full, "node-1", unix_now_ms())
            .expect("issue home")
            .bearer_token
            .to_string()
    });
    let away_full_tok = hub.with_store(|s| {
        s.issue_device("away-full", "Away Full", SyncDeviceRole::Full, "", unix_now_ms())
            .expect("issue away full")
            .bearer_token
            .to_string()
    });
    let away_view_tok = hub.with_store(|s| {
        s.issue_device(
            "away-view",
            "Away View",
            SyncDeviceRole::ViewAndApprove,
            "",
            unix_now_ms(),
        )
        .expect("issue away view")
        .bearer_token
        .to_string()
    });

    let (_term, _publisher) = start_home_publisher(&ws_url, &home_tok, &work_dir);

    let subscriber = start_subscriber(
        &ws_url,
        &away_full_tok,
        dir.path().join("away-full-cache.sqlite"),
        "away-full",
        SyncDeviceRole::Full,
    );
    wait_until(Duration::from_secs(5), || {
        subscriber.supports_conversation_files("node-1").then_some(())
    });
    wait_for_panel_published(&subscriber, "node-1", "panel-1");
    subscriber.set_conversation_subscriptions(vec![SyncPanelRef {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
    }]);

    let (epoch, rev, block_id, notes) = wait_until(Duration::from_secs(10), || {
        find_asset_location(&subscriber, "node-1", "panel-1", "tide-pool-notes.txt")
    });
    let idx = SentFileIndices {
        epoch,
        rev,
        block_id,
        notes,
        empty: find_asset_location(&subscriber, "node-1", "panel-1", "empty.txt")
            .expect("empty")
            .3,
        bundle: find_asset_location(&subscriber, "node-1", "panel-1", "bundle.bin")
            .expect("bundle")
            .3,
        missing: find_asset_location(&subscriber, "node-1", "panel-1", "missing.txt")
            .expect("missing")
            .3,
        folder: find_asset_location(&subscriber, "node-1", "panel-1", "folder.txt")
            .expect("folder")
            .3,
        diagram: find_asset_location(&subscriber, "node-1", "panel-1", "diagram.png")
            .expect("diagram")
            .3,
    };

    assert_happy_transfers(&subscriber, &idx, &small_bytes, &multi_bytes);
    assert_refusals_and_cancel(&subscriber, &idx, &small_bytes, &multi_bytes);

    let view_sub = start_subscriber(
        &ws_url,
        &away_view_tok,
        dir.path().join("away-view-cache.sqlite"),
        "away-view",
        SyncDeviceRole::ViewAndApprove,
    );
    wait_until(Duration::from_secs(5), || view_sub.is_online().then_some(()));
    assert!(!view_sub.supports_conversation_files("node-1"));
    assert_eq!(
        view_sub
            .request_conversation_file(idx.req(idx.notes, MAX_CONVERSATION_FILE_BYTES))
            .err(),
        Some(ConversationFileFetchError::RoleDenied)
    );
}

fn raw_chunk_message(req_id: u64, sub_id: u64, seq: u32, data: Vec<u8>, last: bool, total_size: u64) -> Message {
    let env = SyncEnvelope {
        payload: Some(EnvelopePayload::ConversationFileChunk(ConversationFileChunk {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: req_id,
            subscriber_id: sub_id,
            seq,
            data,
            last,
            total_size,
            outcome: ConversationFileOutcome::Ok as i32,
        })),
    };
    Message::Binary(encode_envelope(&env).expect("enc").into())
}

fn send_raw_chunk(ws: &mut RawWs, req_id: u64, sub_id: u64, seq: u32, data: Vec<u8>, last: bool, total_size: u64) {
    let _ = ws.send(raw_chunk_message(req_id, sub_id, seq, data, last, total_size));
}

fn raw_home_start_request(
    ws_url: &str,
    home_tok: &str,
    caps: &[String],
    subscriber: &SyncSubscriber,
    subscribe_first: bool,
    req: ConversationFileFetchRequest,
) -> (RawWs, ConversationFileFetchHandle, u64, u64) {
    let mut home_ws = connect_raw_home(ws_url, home_tok, "home-1", "node-1", caps.to_vec());
    if subscribe_first {
        wait_for_panel_published(subscriber, "node-1", "panel-1");
        subscriber.set_conversation_subscriptions(vec![SyncPanelRef {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
        }]);
    }
    assert!(
        read_until_payload(&mut home_ws, Duration::from_secs(5), |p| {
            matches!(p, EnvelopePayload::ConversationSubscribe(_))
        })
        .is_some()
    );
    let handle = subscriber.request_conversation_file(req).expect("req");
    let EnvelopePayload::ConversationFileRequest(wire_req) =
        read_until_payload(&mut home_ws, Duration::from_secs(5), |p| {
            matches!(p, EnvelopePayload::ConversationFileRequest(_))
        })
        .expect("wire req")
    else {
        unreachable!();
    };
    (home_ws, handle, wire_req.request_id, wire_req.subscriber_id)
}

#[test]
fn sync_conversation_files_hostile_home_pacing_wrong_total_and_disconnect() {
    let dir = tempdir().expect("dir");
    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let ws_url = format!("ws://{}/sync", hub.local_addr());

    let home_tok = hub.with_store(|s| {
        s.issue_device("home-1", "Home", SyncDeviceRole::Full, "node-1", unix_now_ms())
            .expect("issue home")
            .bearer_token
            .to_string()
    });
    let away_tok = hub.with_store(|s| {
        s.issue_device("away-1", "Away", SyncDeviceRole::Full, "", unix_now_ms())
            .expect("issue away")
            .bearer_token
            .to_string()
    });
    let caps = vec![
        CAPABILITY_CONVERSATION_V1.into(),
        CAPABILITY_CONVERSATION_EPOCH_V1.into(),
        CAPABILITY_CONVERSATION_PICTURES_V1.into(),
        CAPABILITY_CONVERSATION_FILES_V1.into(),
    ];
    let subscriber = start_subscriber(
        &ws_url,
        &away_tok,
        dir.path().join("away-cache.sqlite"),
        "away-1",
        SyncDeviceRole::Full,
    );
    wait_until(Duration::from_secs(5), || {
        subscriber.supports_conversation_files("node-1").then_some(())
    });
    let req = ConversationFileFetchRequest {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
        stream_epoch: 1,
        revision: 1,
        block_id: 1,
        embed_index: 0,
        max_bytes: 1024,
    };

    // Case A: Home breaks pacing (seq 0 and seq 1 without waiting for ack) -> Refused.
    let (mut ws_a, h_a, rid_a, sid_a) =
        raw_home_start_request(&ws_url, &home_tok, &caps, &subscriber, true, req.clone());
    let _ = ws_a.write(raw_chunk_message(rid_a, sid_a, 0, vec![1, 2, 3, 4], false, 8));
    let _ = ws_a.write(raw_chunk_message(rid_a, sid_a, 1, vec![5, 6, 7, 8], true, 8));
    let _ = ws_a.flush();
    // The hub ends the home session at seq 1. The transfer is read after that, because reading seq 0
    // acknowledges it, and an acknowledged seq 0 makes seq 1 valid.
    read_until_payload(&mut ws_a, Duration::from_secs(5), |_| false);
    assert_eq!(collect_transfer(&h_a), Err(ConversationFileFetchError::Refused));
    drop(ws_a);

    // Case B: Home changes total_size on seq 1 -> Refused.
    let (mut ws_b, h_b, rid_b, sid_b) =
        raw_home_start_request(&ws_url, &home_tok, &caps, &subscriber, false, req.clone());
    send_raw_chunk(&mut ws_b, rid_b, sid_b, 0, vec![1, 2, 3, 4], false, 8);
    assert_eq!(
        h_b.recv_timeout(Duration::from_secs(5)),
        Some(ConversationFileEvent::Started { total_size: 8 })
    );
    assert_eq!(
        h_b.recv_timeout(Duration::from_secs(5)),
        Some(ConversationFileEvent::Chunk(vec![1, 2, 3, 4]))
    );
    assert!(
        read_until_payload(&mut ws_b, Duration::from_secs(5), |p| {
            matches!(p, EnvelopePayload::ConversationFileChunkAck(a) if a.seq == 0)
        })
        .is_some()
    );
    send_raw_chunk(&mut ws_b, rid_b, sid_b, 1, vec![5, 6, 7, 8], true, 12);
    assert_eq!(
        h_b.recv_timeout(Duration::from_secs(5)),
        Some(ConversationFileEvent::Failed(ConversationFileFetchError::Refused))
    );
    drop(ws_b);

    // Case C: Home disconnects mid-transfer -> Unavailable.
    let (ws_c, h_c, _, _) = raw_home_start_request(&ws_url, &home_tok, &caps, &subscriber, false, req.clone());
    drop(ws_c);
    assert_eq!(collect_transfer(&h_c), Err(ConversationFileFetchError::Unavailable));

    // Case D: Away disconnects mid-transfer -> home receives ConversationFileCancel.
    let (mut ws_d, _h_d, rid_d, _) = raw_home_start_request(&ws_url, &home_tok, &caps, &subscriber, false, req);
    drop(subscriber);
    assert!(
        read_until_payload(&mut ws_d, Duration::from_secs(5), |p| {
            matches!(p, EnvelopePayload::ConversationFileCancel(c) if c.request_id == rid_d)
        })
        .is_some()
    );
}

#[test]
fn sync_conversation_files_old_hub_and_old_home_capability_gates() {
    let req = ConversationFileFetchRequest {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
        stream_epoch: 1,
        revision: 1,
        block_id: 1,
        embed_index: 0,
        max_bytes: 1024,
    };

    // Part 1: Old hub (Welcome omits conversation-files-v1):
    // supports_conversation_files is false and request returns Unsupported without a wire message.
    let dir_old = tempdir().expect("dir");
    let mut cfg_old = HubConfig::loopback_default(dir_old.path().join("hub-old.sqlite"));
    cfg_old.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    cfg_old.welcome_capabilities_override = Some(vec![
        CAPABILITY_CONVERSATION_V1.into(),
        CAPABILITY_CONVERSATION_EPOCH_V1.into(),
        CAPABILITY_CONVERSATION_PICTURES_V1.into(),
    ]);
    let hub_old = start_hub(&cfg_old).expect("start old hub");
    let url_old = format!("ws://{}/sync", hub_old.local_addr());
    let away_old_tok = hub_old.with_store(|s| {
        s.issue_device("away-1", "Away", SyncDeviceRole::Full, "", unix_now_ms())
            .expect("issue away")
            .bearer_token
            .to_string()
    });
    let sub_old = start_subscriber(
        &url_old,
        &away_old_tok,
        dir_old.path().join("away-old.sqlite"),
        "away-1",
        SyncDeviceRole::Full,
    );
    wait_until(Duration::from_secs(5), || sub_old.is_online().then_some(()));
    assert!(!sub_old.supports_conversation_files("node-1"));
    assert_eq!(
        sub_old.request_conversation_file(req.clone()).err(),
        Some(ConversationFileFetchError::Unsupported)
    );

    // Part 2: New hub + old home (home Hello omits conversation-files-v1):
    // hub rejects with Unavailable and never forwards ConversationFileRequest to the old home.
    let dir_new = tempdir().expect("dir");
    let mut cfg_new = HubConfig::loopback_default(dir_new.path().join("hub-new.sqlite"));
    cfg_new.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub_new = start_hub(&cfg_new).expect("start hub");
    let url_new = format!("ws://{}/sync", hub_new.local_addr());
    let home_tok = hub_new.with_store(|s| {
        s.issue_device("home-old", "Old Home", SyncDeviceRole::Full, "node-1", unix_now_ms())
            .expect("issue home")
            .bearer_token
            .to_string()
    });
    let away_tok = hub_new.with_store(|s| {
        s.issue_device("away-1", "Away", SyncDeviceRole::Full, "", unix_now_ms())
            .expect("issue away")
            .bearer_token
            .to_string()
    });
    let mut old_home_ws = connect_raw_home(
        &url_new,
        &home_tok,
        "home-old",
        "node-1",
        vec![
            CAPABILITY_CONVERSATION_V1.into(),
            CAPABILITY_CONVERSATION_EPOCH_V1.into(),
            CAPABILITY_CONVERSATION_PICTURES_V1.into(),
        ],
    );
    let sub_new = start_subscriber(
        &url_new,
        &away_tok,
        dir_new.path().join("away-new.sqlite"),
        "away-1",
        SyncDeviceRole::Full,
    );
    wait_until(Duration::from_secs(5), || {
        sub_new.supports_conversation_files("node-1").then_some(())
    });
    wait_for_panel_published(&sub_new, "node-1", "panel-1");
    sub_new.set_conversation_subscriptions(vec![SyncPanelRef {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
    }]);
    assert!(
        read_until_payload(&mut old_home_ws, Duration::from_secs(5), |p| {
            matches!(p, EnvelopePayload::ConversationSubscribe(_))
        })
        .is_some()
    );

    let h = sub_new.request_conversation_file(req).expect("req old home");
    assert_eq!(collect_transfer(&h), Err(ConversationFileFetchError::Unavailable));
    assert!(
        read_until_payload(&mut old_home_ws, Duration::from_millis(200), |p| {
            matches!(p, EnvelopePayload::ConversationFileRequest(_))
        })
        .is_none()
    );
}
