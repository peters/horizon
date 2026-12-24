//! A client that connects again after a dead link: the hub ends the old connection of the same run,
//! so a transfer starts at the first try.

use std::fs;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::time::{Duration, Instant};

use horizon_core::Terminal;
#[cfg(unix)]
use horizon_core::sync::SyncPanelKind;
use horizon_core::sync::{SyncDeviceRole, SyncPublisher, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig};
use horizon_hub::{HubConfig, HubHandle, start_hub};
use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_FILES_V1, CAPABILITY_CONVERSATION_PICTURES_V1,
    CAPABILITY_CONVERSATION_V1, CAPABILITY_PANEL_FILE_TRANSFER_V1, CLIENT_INSTANCE_BYTES, ConversationFileRequest,
    ConversationSubscribe, DeviceRole, EnvelopePayload, Hello, PROTOCOL_VERSION, PanelFileOutcome,
    PanelFileUploadReply, decode_hello_frame,
};
use tempfile::TempDir;
use tungstenite::Message;
use tungstenite::stream::MaybeTlsStream;

#[cfg(unix)]
use super::conversation::{catalog_for, fast_pub_cfg, spawn_cat_terminal, write_and_wait_text};
use super::conversation_files::{connect_raw_home, read_until_payload};
use super::panel_file_window::{
    TransferSocket, exchange, issue_tok, make_png_chunk, send_frame, start_home_pub, terminal_with_lines,
};

const INSTANCE: [u8; CLIENT_INSTANCE_BYTES] = [7; CLIENT_INSTANCE_BYTES];
const HALF: &[u8] = b"\x89PNG\r\n\x1a\n0123456789abcdef";
const TRY_AGAIN: Duration = Duration::from_secs(2);

fn local_hub(tmp: &TempDir) -> (HubHandle, String) {
    let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    let hub = start_hub(&HubConfig::new(bind, tmp.path().join("hub.sqlite"))).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    (hub, url)
}

/// Says hello as the connection `number` of one run. The caller reads the reply.
fn say_hello(url: &str, token: &str, number: u64) -> TransferSocket {
    let request = horizon_hub::build_bearer_ws_request(url, token).expect("request");
    let (mut socket, _) = tungstenite::connect(request).expect("connect");
    if let MaybeTlsStream::Plain(stream) = socket.get_ref() {
        stream.set_read_timeout(Some(Duration::from_secs(10))).expect("timeout");
        stream.set_nodelay(true).expect("no delay");
    }
    let capabilities = [
        CAPABILITY_PANEL_FILE_TRANSFER_V1,
        CAPABILITY_CONVERSATION_V1,
        CAPABILITY_CONVERSATION_EPOCH_V1,
        CAPABILITY_CONVERSATION_PICTURES_V1,
        CAPABILITY_CONVERSATION_FILES_V1,
    ];
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: "dev-away".into(),
        display_name: "Away".into(),
        role: DeviceRole::Full as i32,
        capabilities: capabilities.map(Into::into).into(),
        client_instance: INSTANCE.into(),
        connect_number: number,
        ..Default::default()
    };
    send_frame(&mut socket, EnvelopePayload::Hello(hello));
    socket
}

fn connect(url: &str, token: &str, number: u64) -> TransferSocket {
    let mut socket = say_hello(url, token, number);
    let welcome = read_until_payload(&mut socket, Duration::from_secs(5), |p| {
        matches!(p, EnvelopePayload::Welcome(_))
    });
    assert!(welcome.is_some(), "connection {number} must get a Welcome");
    if let MaybeTlsStream::Plain(stream) = socket.get_ref() {
        stream.set_read_timeout(Some(Duration::from_secs(10))).expect("timeout");
    }
    socket
}

/// Sends the first or the last half of a file and waits for the reply of the home.
fn upload_half(socket: &mut TransferSocket, request_id: u64, last: bool) -> PanelFileUploadReply {
    let total = (HALF.len() * 2) as u64;
    let chunk = make_png_chunk("node-home", request_id, u32::from(last), HALF, total, last);
    let EnvelopePayload::PanelFileUploadReply(reply) = exchange(socket, EnvelopePayload::PanelFileUpload(chunk)) else {
        panic!("expected an upload reply");
    };
    assert_eq!((reply.request_id, reply.seq), (request_id, u32::from(last)));
    reply
}

fn assert_saved(reply: &PanelFileUploadReply) {
    assert_eq!(reply.outcome, PanelFileOutcome::Ok as i32);
    assert_eq!(
        fs::read(&reply.saved_path).expect("the saved file"),
        [HALF, HALF].concat()
    );
}

/// The folder is the last field, so it goes away after the home and the hub.
struct UploadHome {
    _publisher: SyncPublisher,
    _hub: HubHandle,
    _terminal: Terminal,
    _tmp: TempDir,
    url: String,
    away_token: String,
}

/// A real home behind a hub with the default time limits.
fn upload_home() -> UploadHome {
    let tmp = TempDir::new().expect("fixture");
    let home = tmp.path().canonicalize().expect("home");
    fs::create_dir(home.join("project")).expect("project");
    let (hub, url) = local_hub(&tmp);
    let node_token = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let away_token = issue_tok(&hub, "dev-away", "Away", DeviceRole::Full, "");
    let terminal = terminal_with_lines(vec!["ready".into()]);
    let publisher = start_home_pub(&url, &node_token, home.clone(), home, &terminal);
    publisher.set_allow_panel_file_fetch(true);
    UploadHome {
        _publisher: publisher,
        _hub: hub,
        _terminal: terminal,
        _tmp: tmp,
        url,
        away_token,
    }
}

#[test]
fn sync_an_upload_starts_at_the_first_try_after_a_reconnect() {
    let home = upload_home();
    let mut old = connect(&home.url, &home.away_token, 1);
    assert_eq!(upload_half(&mut old, 1, false).outcome, PanelFileOutcome::Ok as i32);

    // From here the old link is dead: its socket stays open, and nobody reads or writes it.
    let cut = Instant::now();
    let mut new = connect(&home.url, &home.away_token, 2);
    let mut tries = 1;
    while upload_half(&mut new, tries, false).outcome != PanelFileOutcome::Ok as i32 {
        assert!(tries < 19, "the hub must free the place of the dead connection");
        std::thread::sleep(TRY_AGAIN);
        tries += 1;
    }
    let reply = upload_half(&mut new, tries, true);
    eprintln!("upload complete at try {tries}, {:?} after the cut", cut.elapsed());
    assert_saved(&reply);
    assert_eq!(tries, 1);
}

#[test]
fn sync_a_late_connection_does_not_disturb_a_running_upload() {
    let home = upload_home();
    let mut living = connect(&home.url, &home.away_token, 3);
    assert_eq!(upload_half(&mut living, 1, false).outcome, PanelFileOutcome::Ok as i32);

    let mut late = say_hello(&home.url, &home.away_token, 2);
    let answer = read_until_payload(&mut late, Duration::from_secs(5), |_| true);
    assert!(answer.is_none(), "a connection that the client gave up gets no frame");

    assert_saved(&upload_half(&mut living, 1, true));
}

#[test]
fn sync_a_conversation_file_starts_at_the_first_try_after_a_reconnect() {
    let tmp = TempDir::new().expect("fixture");
    let (hub, url) = local_hub(&tmp);
    let node_token = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let away_token = issue_tok(&hub, "dev-away", "Away", DeviceRole::Full, "");
    let capabilities = [
        CAPABILITY_CONVERSATION_V1,
        CAPABILITY_CONVERSATION_EPOCH_V1,
        CAPABILITY_CONVERSATION_PICTURES_V1,
        CAPABILITY_CONVERSATION_FILES_V1,
    ];
    let mut home = connect_raw_home(
        &url,
        &node_token,
        "dev-home",
        "node-home",
        capabilities.map(Into::into).into(),
    );
    let mut request_at_home = |away: &mut TransferSocket| {
        let (node_id, panel_id) = (String::from("node-home"), String::from("panel-1"));
        send_frame(
            away,
            EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
                node_id: node_id.clone(),
                panel_id: panel_id.clone(),
                ..Default::default()
            }),
        );
        send_frame(
            away,
            EnvelopePayload::ConversationFileRequest(ConversationFileRequest {
                node_id,
                panel_id,
                request_id: 1,
                stream_epoch: 1,
                revision: 1,
                block_id: 1,
                max_bytes: 1024,
                ..Default::default()
            }),
        );
        let request = read_until_payload(&mut home, Duration::from_secs(3), |p| {
            matches!(p, EnvelopePayload::ConversationFileRequest(_))
        });
        request.is_some()
    };

    let mut old = connect(&url, &away_token, 1);
    let board = read_until_payload(
        &mut old,
        Duration::from_secs(5),
        |p| matches!(p, EnvelopePayload::BoardSummary(board) if !board.panels.is_empty()),
    );
    assert!(board.is_some(), "the hub must know the panel before the subscribe");
    assert!(request_at_home(&mut old), "the home must get the first request");
    // The home does not answer, so the first transfer holds the place of the device.
    let mut new = connect(&url, &away_token, 2);
    assert!(
        request_at_home(&mut new),
        "the home must get the request of the new connection"
    );
}

/// Subscribes with a cursor (stream epoch and revision) and gives the first answer of the home.
#[cfg(unix)]
fn read_conversation(socket: &mut TransferSocket, (stream_epoch, last_revision): (u64, u64)) -> EnvelopePayload {
    let subscribe = ConversationSubscribe {
        node_id: "node-home".into(),
        panel_id: "panel-1".into(),
        stream_epoch,
        last_revision,
        ..Default::default()
    };
    send_frame(socket, EnvelopePayload::ConversationSubscribe(subscribe));
    read_until_payload(socket, Duration::from_secs(5), |p| {
        matches!(
            p,
            EnvelopePayload::ConversationFull(_)
                | EnvelopePayload::ConversationDelta(_)
                | EnvelopePayload::ConversationFallback(_)
        )
    })
    .expect("an answer to the subscribe")
}

/// The replaced connection was the last reader, so the home continues from its held state (`SYNC-184`).
#[cfg(unix)]
#[test]
fn sync_a_conversation_continues_with_a_delta_after_a_reconnect() {
    let tmp = TempDir::new().expect("fixture");
    let (hub, url) = local_hub(&tmp);
    let node_token = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let away_token = issue_tok(&hub, "dev-away", "Away", DeviceRole::Full, "");
    let mut terminal = spawn_cat_terminal(tmp.path());
    let question = "\r\n\u{276f} Check the tests\r\n\r\n\u{23fa} Running the suite now.\r\n";
    write_and_wait_text(&mut terminal, question.as_bytes(), "Running the suite now.");
    let publisher = SyncPublisher::start(fast_pub_cfg(&url, &node_token, true)).expect("publisher");
    publisher.set_catalog(catalog_for(vec![("panel-1", SyncPanelKind::Claude, &terminal)]));

    let mut old = connect(&url, &away_token, 1);
    let board = read_until_payload(
        &mut old,
        Duration::from_secs(5),
        |p| matches!(p, EnvelopePayload::BoardSummary(board) if !board.panels.is_empty()),
    );
    assert!(board.is_some(), "the hub must know the panel before the subscribe");
    let EnvelopePayload::ConversationFull(full) = read_conversation(&mut old, (0, 0)) else {
        panic!("the first answer must be a complete document");
    };

    // The old socket stays open, and the agent writes while nobody reads.
    let mut new = connect(&url, &away_token, 2);
    write_and_wait_text(&mut terminal, "\r\n\u{23fa} All passed.\r\n".as_bytes(), "All passed.");
    let EnvelopePayload::ConversationDelta(changed) = read_conversation(&mut new, (full.stream_epoch, full.revision))
    else {
        panic!("the new connection must get only the difference");
    };
    assert_eq!(
        (changed.stream_epoch, changed.base_revision),
        (full.stream_epoch, full.revision)
    );
    assert!(!changed.upsert_blocks.is_empty());

    // Nothing changed before the next connection, so the answer has no blocks.
    let mut next = connect(&url, &away_token, 3);
    let EnvelopePayload::ConversationDelta(same) = read_conversation(&mut next, (full.stream_epoch, changed.revision))
    else {
        panic!("a current cursor must get a delta");
    };
    assert_eq!(
        (same.stream_epoch, same.base_revision),
        (full.stream_epoch, changed.revision)
    );
    assert!(same.upsert_blocks.is_empty());
}

/// Accepts one connection, reads its `Hello` and drops it without a `Welcome`.
fn read_hello(listener: &TcpListener) -> Hello {
    let (stream, _) = listener.accept().expect("accept");
    stream.set_nonblocking(false).expect("blocking");
    let mut socket = tungstenite::accept(stream).expect("handshake");
    let Message::Binary(frame) = socket.read().expect("hello") else {
        panic!("expected a binary frame");
    };
    decode_hello_frame(&frame).expect("a valid Hello")
}

/// The first three `Hello` frames of a new subscriber.
fn hellos_of_a_run(tmp: &TempDir, cache: &str) -> [Hello; 3] {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    let url = format!("ws://{}/sync", listener.local_addr().expect("address"));
    let auth = SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef");
    let role = SyncDeviceRole::Full;
    let mut cfg = SyncSubscriberConfig::new(&url, auth, tmp.path().join(cache), "dev-away", "Away", role);
    (cfg.reconnect_min, cfg.reconnect_max) = (Duration::from_millis(20), Duration::from_millis(50));
    let _subscriber = SyncSubscriber::start(cfg).expect("subscriber");
    let hellos = std::array::from_fn(|_| read_hello(&listener));
    // A connection that waits for an answer ends, so the subscriber stops at once.
    drop(listener);
    hellos
}

#[test]
fn sync_a_subscriber_numbers_the_connections_of_its_run() {
    let tmp = TempDir::new().expect("fixture");
    let runs = [
        hellos_of_a_run(&tmp, "first.sqlite"),
        hellos_of_a_run(&tmp, "second.sqlite"),
    ];
    for run in &runs {
        let instance = &run[0].client_instance;
        assert_eq!(instance.len(), CLIENT_INSTANCE_BYTES);
        for (hello, number) in run.iter().zip(1..) {
            assert_eq!((&hello.client_instance, hello.connect_number), (instance, number));
        }
    }
    assert_ne!(runs[0][0].client_instance, runs[1][0].client_instance);
}
