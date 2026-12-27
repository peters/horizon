//! A message that needs longer than the limits of a session does not end the session of its
//! receiver. The peer is a stand-in hub that sends one message byte by byte.

use std::io::Write as _;
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    DEAD_LINK_REASON_MESSAGE, MIN_ACK_PROBE_AFTER, SyncPublisher, SyncPublisherConfig, SyncSubscriber,
    SyncSubscriberAuth, SyncSubscriberConfig,
};
use horizon_sync_protocol::{
    ClientInputPayload, DEFAULT_INPUT_TTL_MS, DeviceRole, EnvelopePayload, PROTOCOL_VERSION, Ping, Pong, SyncEnvelope,
    Welcome, decode_and_sanitize_envelope, encode_envelope,
};
use tempfile::tempdir;
use tungstenite::{Message, WebSocket};

const TOKEN: &str = "tok_0123456789abcdef0123456789abcdef";
/// The silence limit of a session in the tests without a key.
const SILENCE: Duration = Duration::from_millis(1_500);
/// The time between two pings of a client, which must be shorter than its silence limit.
const PING_EVERY: Duration = Duration::from_millis(500);
/// The time between two bytes of the slow message.
const BYTE_EVERY: Duration = Duration::from_millis(200);
/// Time for a busy computer to do its work after a limit.
const SLACK: Duration = Duration::from_secs(1);
const LONG: Duration = Duration::from_secs(10);
/// The `seq` of the slow message. A large value makes the message long.
const SLOW_SEQ: u64 = u64::MAX;

struct SlowHub {
    listener: TcpListener,
    ws: Option<WebSocket<TcpStream>>,
}

impl SlowHub {
    fn listen() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listen");
        Self { listener, ws: None }
    }

    fn url(&self) -> String {
        format!("ws://{}/sync", self.listener.local_addr().expect("address"))
    }

    fn welcome(&mut self) {
        let (stream, _) = self.listener.accept().expect("accept");
        stream.set_nodelay(true).expect("nodelay");
        stream.set_read_timeout(Some(LONG)).expect("read timeout");
        self.ws = Some(tungstenite::accept(stream).expect("upgrade"));
        self.wait_for(|payload| matches!(payload, EnvelopePayload::Hello(_)));
        self.send(EnvelopePayload::Welcome(Welcome {
            protocol_version: PROTOCOL_VERSION,
            store_id: "store-1".into(),
            role: DeviceRole::Full as i32,
            ..Default::default()
        }));
    }

    fn ws(&mut self) -> &mut WebSocket<TcpStream> {
        self.ws.as_mut().expect("a session")
    }

    fn send(&mut self, payload: EnvelopePayload) {
        let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
        self.ws().send(Message::Binary(bytes.into())).expect("send");
    }

    /// Reads until `wanted` accepts a message, or panics at the end of the session.
    fn wait_for(&mut self, wanted: impl Fn(&EnvelopePayload) -> bool) -> EnvelopePayload {
        loop {
            let Message::Binary(bytes) = self.ws().read().expect("the session must continue") else {
                continue;
            };
            let payload = decode_and_sanitize_envelope(&bytes).expect("decode").payload;
            if let Some(payload) = payload.filter(&wanted) {
                return payload;
            }
        }
    }

    /// Answers the first ping, so the client knows the usual time of an answer.
    fn answer_first_ping(&mut self) {
        let ping = self.wait_for(|payload| matches!(payload, EnvelopePayload::Ping(_)));
        if let EnvelopePayload::Ping(Ping { seq, sent_at_ms, .. }) = ping {
            self.send(EnvelopePayload::Pong(Pong {
                seq,
                sent_at_ms,
                node_health: Vec::new(),
            }));
        }
    }

    /// Writes `bytes` one by one and returns the time before the last one, so the client cannot
    /// have it earlier.
    fn write_slowly(&mut self, bytes: &[u8]) -> Instant {
        let mut last = Instant::now();
        for byte in bytes {
            sleep(BYTE_EVERY);
            last = Instant::now();
            let socket = self.ws().get_mut();
            socket.write_all(&[*byte]).expect("the session must continue");
        }
        last
    }

    /// The time from `since` until the client ends the session, or `LONG` when it does not.
    fn time_until_end(&mut self, since: Instant) -> Duration {
        while since.elapsed() < LONG && self.ws().read().is_ok() {}
        since.elapsed()
    }

    /// Sends the slow message and checks that the client answers it in the same session.
    fn assert_slow_message_is_answered(&mut self, limit: Duration) {
        let message = slow_message();
        let started = Instant::now();
        self.write_slowly(&message);
        assert!(started.elapsed() > limit, "the message must take longer than the limit");
        self.wait_for(|payload| matches!(payload, EnvelopePayload::Pong(pong) if pong.seq == SLOW_SEQ));
        self.listener.set_nonblocking(true).expect("nonblocking");
        assert!(self.listener.accept().is_err(), "the client must not connect again");
    }
}

/// One complete WebSocket message, which a client answers with a `Pong`.
fn slow_message() -> Vec<u8> {
    let ping = EnvelopePayload::Ping(Ping {
        seq: SLOW_SEQ,
        sent_at_ms: u64::MAX,
        node_health: None,
    });
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(ping) }).expect("encode");
    let len = u8::try_from(bytes.len()).expect("a short message");
    assert!((20..126).contains(&len), "{len} bytes");
    [&[0x82, len], bytes.as_slice()].concat()
}

fn start_subscriber(hub: &SlowHub, dir: &Path, silence: Duration) -> SyncSubscriber {
    let mut cfg = SyncSubscriberConfig::new(
        &hub.url(),
        SyncSubscriberAuth::bearer(TOKEN),
        dir.join("away.sqlite"),
        "dev-away",
        "Away",
        DeviceRole::Full,
    );
    (cfg.ping_interval, cfg.silence_timeout) = (PING_EVERY, silence);
    SyncSubscriber::start(cfg).expect("start subscriber")
}

fn start_home(hub: &SlowHub) -> SyncPublisher {
    let mut cfg = SyncPublisherConfig::new(&hub.url(), TOKEN, "dev-home", "home-1", "Home");
    (cfg.ping_interval, cfg.silence_timeout) = (PING_EVERY, SILENCE);
    SyncPublisher::start(cfg).expect("start home")
}

/// Sends one key that the hub does not confirm, and returns the time before it.
fn send_key(hub: &mut SlowHub, sub: &SyncSubscriber) -> Instant {
    hub.answer_first_ping();
    let deadline = Instant::now() + LONG;
    while sub.hub_latency().rtt_p95().is_none() {
        assert!(Instant::now() < deadline, "no RTT sample");
        sleep(Duration::from_millis(5));
    }
    let sent = Instant::now();
    let key = ClientInputPayload::RawBytes(b"x".to_vec());
    sub.enqueue_input("home-1", "p-1", key, DEFAULT_INPUT_TTL_MS)
        .expect("key");
    hub.wait_for(|payload| matches!(payload, EnvelopePayload::ClientInput(_)));
    sent
}

/// Checks that the client counted from the last byte, not from its last complete message.
fn assert_ended_between(first: Duration, last: Duration, elapsed: Duration) {
    let in_time = elapsed >= first && elapsed < last + SLACK;
    assert!(in_time, "ended after {elapsed:?}, not between {first:?} and {last:?}");
}

#[test]
fn sync_slow_message_keeps_the_session_of_an_away_device() {
    let dir = tempdir().expect("directory");
    let mut hub = SlowHub::listen();
    let mut sub = start_subscriber(&hub, dir.path(), SILENCE);
    hub.welcome();
    hub.assert_slow_message_is_answered(2 * SILENCE);
    assert_eq!(sub.last_error(), None);
    assert!(sub.shutdown(LONG));
}

#[test]
fn sync_slow_message_keeps_the_session_of_a_home() {
    let mut hub = SlowHub::listen();
    let mut home = start_home(&hub);
    hub.welcome();
    hub.assert_slow_message_is_answered(2 * SILENCE);
    assert!(home.shutdown(LONG));
}

#[test]
fn sync_message_that_stops_ends_the_session_of_an_away_device() {
    let dir = tempdir().expect("directory");
    let mut hub = SlowHub::listen();
    let mut sub = start_subscriber(&hub, dir.path(), SILENCE);
    hub.welcome();
    let last_byte = hub.write_slowly(&slow_message()[..10]);
    assert_ended_between(SILENCE, SILENCE, hub.time_until_end(last_byte));
    drop(hub);
    assert!(sub.shutdown(LONG));
}

#[test]
fn sync_slow_message_is_no_answer_to_a_key() {
    let dir = tempdir().expect("directory");
    let mut hub = SlowHub::listen();
    let mut sub = start_subscriber(&hub, dir.path(), LONG);
    hub.welcome();
    let sent = send_key(&mut hub, &sub);
    let ended = slow_message().iter().any(|byte| {
        sleep(BYTE_EVERY);
        hub.ws().get_mut().write_all(&[*byte]).is_err()
    });
    assert!(ended, "the dead link rule must end the session during the message");
    // The write that fails is up to two bytes later than the end.
    let last = 2 * MIN_ACK_PROBE_AFTER + 2 * BYTE_EVERY;
    assert_ended_between(MIN_ACK_PROBE_AFTER, last, sent.elapsed());
    assert_eq!(sub.last_error().as_deref(), Some(DEAD_LINK_REASON_MESSAGE));
    drop(hub);
    assert!(sub.shutdown(LONG));
}

#[test]
fn sync_message_that_stops_ends_the_session_of_a_home() {
    let mut hub = SlowHub::listen();
    let mut home = start_home(&hub);
    hub.welcome();
    let last_byte = hub.write_slowly(&slow_message()[..10]);
    assert_ended_between(SILENCE, SILENCE, hub.time_until_end(last_byte));
    drop(hub);
    assert!(home.shutdown(LONG));
}
