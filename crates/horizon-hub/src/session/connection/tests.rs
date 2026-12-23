use std::net::TcpListener;
use std::sync::atomic::AtomicBool;

use horizon_sync_protocol::{PROTOCOL_VERSION, ScrollbackPageResponse, encode_envelope};
use tungstenite::WebSocket;
use tungstenite::client::client_with_config;

use super::*;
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

/// A session of the hub that this test turns itself, and its client, which never reads.
fn open<'a>(hub: &'a HubHandle, stop: &'a AtomicBool) -> (ConnCtx<'a>, WebSocket<TcpStream>) {
    let token = hub
        .with_store(|s| s.issue_device("dev-v", "Viewer", DeviceRole::Full, "", unix_now_ms()))
        .expect("issue device")
        .bearer_token;
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let client = std::thread::spawn(move || {
        let request = build_bearer_ws_request(&format!("ws://{addr}/sync"), &token).expect("request");
        let stream = TcpStream::connect(addr).expect("connect");
        let (mut ws, _) = client_with_config(request, stream, Some(ws_transport_config())).expect("handshake");
        let hello = env_of(EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: "dev-v".into(),
            role: DeviceRole::Full as i32,
            ..Default::default()
        }));
        ws.send(Message::Binary(encode_envelope(&hello).expect("encode").into()))
            .expect("hello");
        ws
    });
    let (stream, _) = listener.accept().expect("accept");
    let ctx = open_session(stream, hub.shared(), stop).expect("open session");
    (ctx, client.join().expect("client"))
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
    for _ in 0..PAGES {
        let page = ScrollbackPageResponse {
            lines: vec!["x".repeat(500); 512],
            ..Default::default()
        };
        let mut st = hub.shared().lock();
        let slot = st.sessions.get_mut(&ctx.conn_id).expect("slot");
        assert!(slot.try_push_control(EnvelopePayload::ScrollbackPageResponse(page)));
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

    let turns = turns_in_measured_time(&mut ctx);
    assert!(ctx.writer.is_blocked());
    assert!(turns <= MOST_TURNS, "{turns} turns in {MEASURED:?}");
}
