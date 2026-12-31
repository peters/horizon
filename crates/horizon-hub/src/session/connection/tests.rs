use std::net::TcpListener;
use std::sync::atomic::AtomicBool;

use horizon_sync_protocol::{
    BoardSummary, CAPABILITY_INPUT_STATUS_RECONCILE_V1, ClientInput, InputStatus, PROTOCOL_VERSION,
    PRUNED_INPUT_STATUS_DETAIL, Pong, ScrollbackPageResponse, client_input, decode_envelope, encode_envelope,
};
use tungstenite::WebSocket;
use tungstenite::client::client_with_config;

use super::*;
use crate::session::SessionSlot;
use crate::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, ws_transport_config};

/// More than the socket buffers of Linux and macOS hold.
const PAGES: usize = 64;
const MEASURED: Duration = Duration::from_millis(600);
/// One turn for each poll time, and some for events and a due ping.
const MOST_TURNS: u128 = MEASURED.as_millis() / POLL_READ_TIMEOUT.as_millis() + 20;

fn start_test_hub(tmp: &tempfile::TempDir) -> HubHandle {
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    cfg.ping_interval = Duration::from_secs(5);
    cfg.silence_timeout = Duration::from_secs(30);
    start_hub(&cfg).expect("start hub")
}

/// A session of the hub that this test turns itself, and its client, which reads only when the test does.
fn open<'a>(hub: &'a HubHandle, stop: &'a AtomicBool) -> (ConnCtx<'a>, WebSocket<TcpStream>) {
    open_with(hub, stop, issue_viewer(hub), Hello::default())
}

fn issue_viewer(hub: &HubHandle) -> String {
    hub.with_store(|s| s.issue_device("dev-v", "Viewer", DeviceRole::Full, "", unix_now_ms()))
        .expect("issue device")
        .bearer_token
        .to_string()
}

/// The client says `hello`, completed with the fields that each viewer sends.
fn open_with<'a>(
    hub: &'a HubHandle,
    stop: &'a AtomicBool,
    token: String,
    hello: Hello,
) -> (ConnCtx<'a>, WebSocket<TcpStream>) {
    let known_store_id = hub.with_store(|s| s.store_id().to_string());
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let client = std::thread::spawn(move || {
        let request = build_bearer_ws_request(&format!("ws://{addr}/sync"), &token).expect("request");
        let stream = TcpStream::connect(addr).expect("connect");
        let (mut ws, _) = client_with_config(request, stream, Some(ws_transport_config())).expect("handshake");
        let hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: "dev-v".into(),
            role: DeviceRole::Full as i32,
            known_store_id,
            capabilities: vec![CAPABILITY_INPUT_STATUS_RECONCILE_V1.into()],
            ..hello
        };
        send(&mut ws, EnvelopePayload::Hello(hello));
        ws
    });
    let (stream, _) = listener.accept().expect("accept");
    let ctx = open_session(stream, hub.shared(), stop).expect("open session");
    (ctx, client.join().expect("client"))
}

fn send(client: &mut WebSocket<TcpStream>, payload: EnvelopePayload) {
    let frame = encode_envelope(&env_of(payload)).expect("encode");
    client.send(Message::Binary(frame.into())).expect("send");
}

fn receive(client: &mut WebSocket<TcpStream>) -> EnvelopePayload {
    loop {
        if let Message::Binary(frame) = client.read().expect("read") {
            return decode_envelope(&frame).expect("decode").payload.expect("payload");
        }
    }
}

fn with_slot<T>(ctx: &ConnCtx<'_>, f: impl FnOnce(&mut SessionSlot) -> T) -> T {
    f(ctx.shared.lock().sessions.get_mut(&ctx.conn_id).expect("slot"))
}

/// Turns the session until its write waits for the client and more output waits behind it.
fn block_the_write(ctx: &mut ConnCtx<'_>) {
    for _ in 0..PAGES {
        let page = ScrollbackPageResponse {
            lines: vec!["x".repeat(500); 512],
            ..Default::default()
        };
        let page = EnvelopePayload::ScrollbackPageResponse(page);
        assert!(with_slot(ctx, |slot| slot.try_push_control(page)));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while ctx.writer.stalled_for() < Duration::from_millis(100) {
        assert!(ctx.turn().is_continue(), "the session must go on");
        assert!(Instant::now() < deadline, "the write must block");
    }
    assert!(
        has_outbound_pending(ctx.shared, ctx.conn_id),
        "more output must wait behind the blocked write"
    );
}

fn turns_in_measured_time(ctx: &mut ConnCtx<'_>) -> u128 {
    let started = Instant::now();
    let mut turns = 0;
    while started.elapsed() < MEASURED {
        assert!(ctx.turn().is_continue(), "the session must go on");
        turns += 1;
    }
    turns
}

#[test]
fn an_idle_session_waits_in_the_poll() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let stop = AtomicBool::new(false);
    let (mut ctx, _client) = open(&hub, &stop);

    let turns = turns_in_measured_time(&mut ctx);
    assert!(turns <= MOST_TURNS, "{turns} turns in {MEASURED:?}");
}

#[test]
fn a_session_with_a_blocked_write_waits_in_the_poll() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let stop = AtomicBool::new(false);
    let (mut ctx, _client) = open(&hub, &stop);
    block_the_write(&mut ctx);

    let turns = turns_in_measured_time(&mut ctx);
    assert!(ctx.writer.is_blocked());
    assert!(turns <= MOST_TURNS, "{turns} turns in {MEASURED:?}");
}

#[test]
fn a_full_control_queue_drops_a_reply_and_keeps_the_session() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let stop = AtomicBool::new(false);
    let (mut ctx, mut client) = open(&hub, &stop);
    let newest = ClientInput {
        device_id: "dev-v".into(),
        input_seq: 1000,
        target_node_id: "home".into(),
        target_panel_id: "panel".into(),
        payload: Some(client_input::Payload::RawBytes(b"x".to_vec())),
        ..Default::default()
    };
    hub.with_store(|s| s.enqueue_client_input(DeviceRole::Full, &newest, unix_now_ms()))
        .expect("store the newest input");
    let query = InputStatus {
        device_id: "dev-v".into(),
        input_seq: 1,
        ..Default::default()
    };
    let second_query = InputStatus {
        input_seq: 2,
        ..query.clone()
    };

    block_the_write(&mut ctx);
    // The socket can still accept bytes, and an empty writer takes messages out of the queue. With all pages in the
    // writer, it does not become empty before the client reads.
    while !with_slot(&ctx, |slot| slot.control_queue.is_empty()) {
        ctx.queue_next_step().expect("queue the pages");
    }
    let mut fillers = 0;
    let filler = || EnvelopePayload::Pong(Pong::default());
    while with_slot(&ctx, |slot| slot.try_push_control(filler())) {
        fillers += 1;
    }
    send(&mut client, EnvelopePayload::InputStatus(query));
    let before = ctx.last_rx;
    let deadline = Instant::now() + Duration::from_secs(10);
    while ctx.last_rx == before {
        assert!(ctx.turn().is_continue(), "a full queue must not end the session");
        assert!(Instant::now() < deadline, "the hub must read the query");
    }
    assert!(ctx.writer.is_blocked() && with_slot(&ctx, |slot| slot.is_control_queue_full()));

    let reader = std::thread::spawn(move || {
        while fillers > 0 {
            match receive(&mut client) {
                EnvelopePayload::Pong(_) => fillers -= 1,
                EnvelopePayload::InputStatus(_) => panic!("the hub must drop the reply to the first query"),
                _ => {}
            }
        }
        // A kept reply to the first query would arrive now, before the reply to this one.
        send(&mut client, EnvelopePayload::InputStatus(second_query));
        loop {
            if let EnvelopePayload::InputStatus(reply) = receive(&mut client) {
                return (client, reply);
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !reader.is_finished() {
        assert!(ctx.turn().is_continue(), "the session must go on");
        assert!(Instant::now() < deadline, "the new query must get its reply");
    }
    let (_client, reply) = reader.join().expect("reader");
    assert_eq!(
        (reply.input_seq, reply.detail.as_str()),
        (2, PRUNED_INPUT_STATUS_DETAIL)
    );
}

#[test]
fn an_input_in_the_old_connection_has_no_effect_after_the_new_welcome() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let stop = AtomicBool::new(false);
    let token = issue_viewer(&hub);
    let hello = |connect_number| Hello {
        client_instance: vec![7; 16],
        connect_number,
        ..Default::default()
    };
    let input = |input_seq| {
        EnvelopePayload::ClientInput(ClientInput {
            device_id: "dev-v".into(),
            input_seq,
            target_node_id: "home".into(),
            target_panel_id: "panel".into(),
            payload: Some(client_input::Payload::RawBytes(b"yes\r".to_vec())),
            ..Default::default()
        })
    };
    let waiting_inputs = || {
        hub.with_store(|s| s.pending_inputs_for_node("home", unix_now_ms()))
            .expect("inputs")
            .len()
    };

    // The hub does not read the input before it registers the new connection.
    let (mut old, mut old_client) = open_with(&hub, &stop, token.clone(), hello(1));
    send(&mut old_client, input(1));
    let (mut new, mut new_client) = open_with(&hub, &stop, token, hello(2));
    assert!(new.turn().is_continue());
    let EnvelopePayload::Welcome(welcome) = receive(&mut new_client) else {
        panic!("the first frame must be the Welcome");
    };
    assert_eq!(welcome.acked_input_seq, 0);

    let deadline = Instant::now() + Duration::from_secs(1);
    while old.turn().is_continue() && Instant::now() < deadline {}
    assert_eq!(waiting_inputs(), 0, "the Welcome said that the input did not arrive");

    // The person sends the text again, and it arrives one time.
    send(&mut new_client, input(2));
    let deadline = Instant::now() + Duration::from_secs(10);
    while waiting_inputs() == 0 {
        assert!(new.turn().is_continue(), "the new session must go on");
        assert!(Instant::now() < deadline, "the hub must accept the input");
    }
    assert!(new.turn().is_continue());
    assert_eq!(waiting_inputs(), 1);
}

#[test]
fn a_newer_board_takes_the_place_of_the_one_that_waits() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let stop = AtomicBool::new(false);
    let (ctx, _client) = open(&hub, &stop);
    let mut st = hub.shared().lock();
    let slot = st.sessions.get_mut(&ctx.conn_id).expect("slot");
    slot.control_queue.clear();
    let board = |board_rev| BoardSummary {
        board_rev,
        ..Default::default()
    };
    let pong = EnvelopePayload::Pong(Pong {
        seq: 1,
        sent_at_ms: 1,
        node_health: Vec::new(),
    });

    slot.push_control(pong.clone());
    slot.push_board(board(1));
    while slot.try_push_control(pong.clone()) {}
    let full = slot.control_queue.len();
    slot.push_board(board(2));

    assert_eq!(
        slot.control_queue.len(),
        full,
        "a full queue still takes the newer board"
    );
    assert_eq!(
        slot.control_queue[1],
        env_of(EnvelopePayload::BoardSummary(board(2))),
        "the board keeps its place behind the first message"
    );
    let boards = slot.control_queue.iter();
    let boards = boards.filter(|env| matches!(env.payload, Some(EnvelopePayload::BoardSummary(_))));
    assert_eq!(boards.count(), 1);
}

/// Turns the session until it ends and gives the cause that the loop saw.
fn cause_after_end(ctx: &mut ConnCtx<'_>) -> SessionEnd {
    let deadline = Instant::now() + Duration::from_secs(10);
    while ctx.turn().is_continue() {
        assert!(Instant::now() < deadline, "the session must end");
    }
    ctx.end
}

#[test]
fn each_way_out_of_the_loop_has_its_own_cause() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let stop = AtomicBool::new(false);
    let token = issue_viewer(&hub);
    let open = || open_with(&hub, &stop, token.clone(), Hello::default());

    let (mut closed, mut client) = open();
    client.close(None).expect("close");
    assert_eq!(cause_after_end(&mut closed), SessionEnd::ClosedByPeer);

    let (mut lost, client) = open();
    drop(client);
    assert_eq!(cause_after_end(&mut lost), SessionEnd::ConnectionLost);

    let (mut refused, mut client) = open();
    client.send(Message::Text("text".into())).expect("send");
    assert_eq!(cause_after_end(&mut refused), SessionEnd::Refused);

    let (mut silent, _client) = open();
    silent.silence_to = Duration::ZERO;
    assert_eq!(cause_after_end(&mut silent), SessionEnd::Silent);

    let (mut stalled, _client) = open();
    block_the_write(&mut stalled);
    stalled.write_stall_to = Duration::from_millis(100);
    assert_eq!(cause_after_end(&mut stalled), SessionEnd::WriteStalled);
}

#[test]
fn the_first_cause_of_an_end_stays() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let stop = AtomicBool::new(false);
    let (ctx, _client) = open(&hub, &stop);

    assert!(hub.revoke_device("dev-v").expect("revoke"));
    with_slot(&ctx, |slot| {
        slot.end(SessionEnd::ConnectionLost);
        assert_eq!(slot.end_cause, Some(SessionEnd::AccessEnded));
    });
}
