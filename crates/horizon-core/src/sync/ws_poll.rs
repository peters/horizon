//! Event-driven WebSocket polling via `mio::Poll` and `mio::Waker`.
//!
//! Keeps sync publisher and subscriber loops asleep when idle while waking
//! immediately on either socket readability or local state changes (queued
//! inputs, PTY output, catalog updates, or shutdown).

use std::io::{self, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    DeviceRole, EnvelopePayload, Hello, MAX_FRAME_BYTES, MAX_LABEL_CHARS, PROTOCOL_VERSION, SyncEnvelope, Welcome,
    decode_and_sanitize_envelope, encode_envelope, sanitize_label, split_hello_capabilities, validate_token_format,
};
use socket2::{SockRef, TcpKeepalive};
use tungstenite::client::{IntoClientRequest as _, client_with_config};
use tungstenite::handshake::client::{ClientHandshake, Request, Response};
use tungstenite::http::HeaderValue;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Error as WsErr, Message, WebSocket};
use url::Url;
use zeroize::Zeroizing;

use super::{
    PubResult, SyncPublisherConfig, SyncPublisherError, SyncSubscriberAuth, SyncSubscriberConfig, capabilities,
    device_video, frame_pacing, node_hello_capabilities, subscriber,
};

/// Apply standard sync TCP nodelay, handshake timeouts, and keepalive settings.
pub(super) fn configure_sync_tcp(stream: &TcpStream, timeout: Duration) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let ka = TcpKeepalive::new()
        .with_time(Duration::from_secs(15))
        .with_interval(Duration::from_secs(5));
    let _ = SockRef::from(stream).set_tcp_keepalive(&ka);
}

pub(super) type HandshakeError = tungstenite::HandshakeError<ClientHandshake<SyncStream>>;

/// The WebSocket handshake of the sync publisher and subscriber, with a bound for the frames.
pub(super) fn handshake(
    request: Request,
    stream: TcpStream,
    max_frame_bytes: usize,
) -> Result<(SyncSocket, Response), Box<HandshakeError>> {
    let cap = max_frame_bytes.saturating_add(4_096);
    let mut cfg = WebSocketConfig::default();
    (cfg.max_message_size, cfg.max_frame_size) = (Some(cap), Some(cap));
    client_with_config(request, SyncStream::new(stream), Some(cfg)).map_err(Box::new)
}

/// The WebSocket of an away device or of the node connection of a home.
pub(crate) type SyncSocket = WebSocket<SyncStream>;

/// Counts the bytes that a read took from the socket. The count is in the stream, because
/// `WebSocket::read` does not report the bytes of a message that is not complete, and it can
/// write too.
#[derive(Debug)]
pub(crate) struct SyncStream {
    tcp: TcpStream,
    received: u64,
    #[cfg(test)]
    during_the_next_read: Option<(TcpStream, Vec<u8>)>,
}

impl SyncStream {
    pub(crate) fn new(tcp: TcpStream) -> Self {
        Self {
            tcp,
            received: 0,
            #[cfg(test)]
            during_the_next_read: None,
        }
    }

    pub(crate) fn tcp(&self) -> &TcpStream {
        &self.tcp
    }
}

impl Read for SyncStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(test)]
        parts::arrive_during_a_read(self);
        let count = self.tcp.read(buf)?;
        self.received = self.received.wrapping_add(count as u64);
        Ok(count)
    }
}

impl Write for SyncStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tcp.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

const SOCK_TOKEN: mio::Token = mio::Token(0);
const WAKE_TOKEN: mio::Token = mio::Token(1);

/// Thread-safe holder for the active session's [`mio::Waker`].
#[derive(Default)]
pub(crate) struct WsWakeSlot(Mutex<Option<Arc<mio::Waker>>>);

impl WsWakeSlot {
    pub(crate) fn attach(&self, waker: Arc<mio::Waker>) -> WsWakeGuard<'_> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker);
        WsWakeGuard(self)
    }

    pub(crate) fn clear(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub(crate) fn wake(&self) {
        let waker = self.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(w) = waker {
            let _ = w.wake();
        }
    }
}

/// Clears a [`WsWakeSlot`] when the owning WebSocket session exits.
pub(crate) struct WsWakeGuard<'a>(&'a WsWakeSlot);

impl Drop for WsWakeGuard<'_> {
    fn drop(&mut self) {
        self.0.clear();
    }
}

/// What one [`WsPoll::read`] found.
#[derive(Debug, PartialEq)]
pub(crate) enum WsRead {
    Message(Message),
    /// No message is complete, and the socket has no more bytes. `part_arrived` tells that this
    /// read took bytes of a message that is not complete.
    Empty {
        part_arrived: bool,
    },
    /// The peer closed the connection, or the connection failed.
    Ended,
}

/// Polls a WebSocket's underlying TCP socket alongside a [`mio::Waker`].
pub(crate) struct WsPoll {
    poll: mio::Poll,
    events: mio::Events,
    waker: Arc<mio::Waker>,
    _mio_stream: mio::net::TcpStream,
}

impl WsPoll {
    pub(crate) fn new(ws: &SyncSocket) -> io::Result<Self> {
        let poll = mio::Poll::new()?;
        let waker = Arc::new(mio::Waker::new(poll.registry(), WAKE_TOKEN)?);
        let cloned = ws.get_ref().tcp().try_clone()?;
        let mut mio_stream = mio::net::TcpStream::from_std(cloned);
        poll.registry()
            .register(&mut mio_stream, SOCK_TOKEN, mio::Interest::READABLE)?;
        Ok(Self {
            poll,
            events: mio::Events::with_capacity(8),
            waker,
            _mio_stream: mio_stream,
        })
    }

    pub(crate) fn waker(&self) -> Arc<mio::Waker> {
        Arc::clone(&self.waker)
    }

    pub(crate) fn prepare_read(ws: &SyncSocket) {
        let _ = ws.get_ref().tcp().set_nonblocking(true);
    }

    /// Reads the next message and never waits for bytes.
    ///
    /// `part_arrived` compares the bytes that the stream received before and after the read. A byte
    /// thus counts one time, in the read that took it, also when it arrives during that read. An
    /// error and the end of the connection bring no byte.
    pub(crate) fn read(ws: &mut SyncSocket) -> WsRead {
        Self::prepare_read(ws);
        let before = ws.get_ref().received;
        match ws.read() {
            Ok(message) => WsRead::Message(message),
            Err(WsErr::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => WsRead::Empty {
                part_arrived: ws.get_ref().received != before,
            },
            Err(_) => WsRead::Ended,
        }
    }

    pub(crate) fn restore_blocking(ws: &SyncSocket) {
        let _ = ws.get_ref().tcp().set_nonblocking(false);
    }

    pub(crate) fn wait(&mut self, timeout: Option<Duration>) {
        let _ = self.poll.poll(&mut self.events, timeout);
    }
}

pub(crate) fn send_payload(ws: &mut SyncSocket, payload: EnvelopePayload) -> PubResult<()> {
    let _ = ws.get_ref().tcp().set_nonblocking(false);
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
    ws.send(Message::Binary(bytes.into()))
        .map_err(|e| SyncPublisherError::WebSocket(Box::new(e)))
}

pub(crate) fn connect_node_ws(
    cfg: &SyncPublisherConfig,
    known: &str,
    video_caps: device_video::VideoCapabilities,
) -> PubResult<(SyncSocket, Welcome)> {
    let parsed = Url::parse(&cfg.hub_url).map_err(|e| SyncPublisherError::InvalidUrl(e.to_string()))?;
    let addrs = parsed.socket_addrs(|| Some(80))?;
    let init = Err(std::io::Error::new(ErrorKind::AddrNotAvailable, "no hub address"));
    let stream = addrs.iter().fold(init, |acc, a| {
        acc.or_else(|_| TcpStream::connect_timeout(a, cfg.hello_timeout))
    })?;
    configure_sync_tcp(&stream, cfg.hello_timeout);
    let mut req = cfg.hub_url.as_str().into_client_request().map_err(Box::new)?;
    set_ws_hdr(
        &mut req,
        "Authorization",
        &format!("Bearer {}", cfg.bearer_token.as_str()),
        true,
    )?;

    let (mut ws, _) =
        handshake(req, stream, MAX_FRAME_BYTES).map_err(|e| SyncPublisherError::Handshake(e.to_string()))?;

    let clean = sanitize_label(&cfg.display_name, MAX_LABEL_CHARS);
    let mut hello = Hello::default();
    (hello.protocol_version, hello.role, hello.color_idx) = (PROTOCOL_VERSION, DeviceRole::Full as i32, cfg.color_idx);
    (hello.device_id, hello.node_id, hello.known_store_id) = (cfg.device_id.clone(), cfg.node_id.clone(), known.into());
    hello.display_name = if clean.is_empty() { cfg.node_id.clone() } else { clean };
    (hello.capabilities, hello.more_capabilities) = split_hello_capabilities(node_hello_capabilities(
        video_caps,
        cfg.enable_conversation_sync,
        cfg.story_feed.is_some(),
    ));
    (hello.client_software, hello.client_version) = (cfg.client_software.clone(), cfg.client_version.clone());
    send_payload(&mut ws, EnvelopePayload::Hello(hello))?;
    let (welcome, _) = await_welcome(&mut ws, cfg.hello_timeout, DeviceRole::Full)?;

    let (min_w, max_w) = (Duration::from_millis(50), Duration::from_secs(2));
    let sock = ws.get_ref().tcp();
    let _ = sock.set_read_timeout(Some(frame_pacing::publisher_read_poll(cfg.poll_interval)));
    let _ = sock.set_write_timeout(Some(cfg.silence_timeout.clamp(min_w, max_w)));
    Ok((ws, welcome))
}

type SubWsRes = PubResult<(SyncSocket, Welcome, Duration, Option<horizon_netsim::LinkProxy>)>;
type OutTok = Option<Zeroizing<String>>;

pub(crate) fn connect_sub_ws(
    cfg: &mut SyncSubscriberConfig,
    opts: subscriber::SubConnectOpts<'_>,
    out: &mut OutTok,
) -> SubWsRes {
    let parsed = Url::parse(&cfg.hub_url).map_err(|e| SyncPublisherError::InvalidUrl(e.to_string()))?;
    let (stream, sim_proxy) = subscriber::open_sub_tcp_stream(&parsed, cfg.hello_timeout, opts.simulated_link)?;
    configure_sync_tcp(&stream, cfg.hello_timeout);
    let mut req = cfg.hub_url.as_str().into_client_request().map_err(Box::new)?;
    let clean = sanitize_label(&cfg.display_name, MAX_LABEL_CHARS);
    let eff_name = if clean.is_empty() { cfg.device_id.clone() } else { clean };
    if let SyncSubscriberAuth::BearerToken(t) = &cfg.auth {
        set_ws_hdr(&mut req, "Authorization", &format!("Bearer {}", t.as_str()), true)?;
    } else if let SyncSubscriberAuth::PairingCode(code) = &cfg.auth {
        set_ws_hdr(&mut req, "X-Horizon-Pairing-Code", code.trim_ascii(), true)?;
        set_ws_hdr(&mut req, "X-Horizon-Device-Id", &cfg.device_id, false)?;
        set_ws_hdr(&mut req, "X-Horizon-Device-Name", &eff_name, false)?;
        let trimmed_node = cfg.node_id.trim();
        if !trimmed_node.is_empty() {
            set_ws_hdr(&mut req, "X-Horizon-Node-Id", trimmed_node, false)?;
        }
    }
    let (mut ws, resp) = handshake(req, stream, MAX_FRAME_BYTES).map_err(|e| map_ws_handshake_error(*e))?;
    let th = resp.headers().get("X-Horizon-Device-Token");
    if let Some(raw_tok) = th.and_then(|v| v.to_str().ok()) {
        validate_token_format(raw_tok)?;
        let z = Zeroizing::new(raw_tok.to_string());
        (cfg.auth, *out) = (SyncSubscriberAuth::BearerToken(z.clone()), Some(z));
    }
    if cfg.adopt_granted_role
        && let Some(adopted) = resp
            .headers()
            .get(horizon_hub::DEVICE_ROLE_HEADER)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_device_role_header)
    {
        cfg.role = adopted;
    }
    let mut h = Hello::default();
    (h.protocol_version, h.role) = (PROTOCOL_VERSION, cfg.role as i32);
    (h.device_id, h.display_name, h.known_store_id) = (cfg.device_id.clone(), eff_name, opts.known.into());
    h.capabilities = capabilities::sub_hello_capabilities(opts.browser_video, cfg.enable_conversation_sync);
    (h.client_software, h.client_version) = (cfg.client_software.clone(), cfg.client_version.clone());
    (h.client_instance, h.connect_number) = (opts.client_instance.into(), opts.connect_number);
    send_payload(&mut ws, EnvelopePayload::Hello(h))?;
    let (welcome, welcome_after) = await_welcome(&mut ws, cfg.hello_timeout, cfg.role)?;
    let (ms, sock) = (Duration::from_millis, ws.get_ref().tcp());
    let _ = sock.set_read_timeout(Some(cfg.poll_interval.clamp(ms(5), ms(25))));
    let _ = sock.set_write_timeout(Some(cfg.silence_timeout.clamp(ms(50), ms(2_000))));
    Ok((ws, welcome, welcome_after, sim_proxy))
}

fn set_ws_hdr(req: &mut Request, k: &'static str, v: &str, sec: bool) -> PubResult<()> {
    let mut hdr = HeaderValue::from_str(v).map_err(|_| SyncPublisherError::Handshake("invalid auth".into()))?;
    hdr.set_sensitive(sec);
    req.headers_mut().insert(k, hdr);
    Ok(())
}

fn map_ws_handshake_error(err: HandshakeError) -> SyncPublisherError {
    match err {
        tungstenite::HandshakeError::Failure(WsErr::Http(resp)) => SyncPublisherError::HttpRejected {
            status: resp.status().as_u16(),
            message: resp.status().canonical_reason().unwrap_or("rejected").to_string(),
        },
        tungstenite::HandshakeError::Failure(WsErr::Io(io)) => SyncPublisherError::Io(io),
        tungstenite::HandshakeError::Failure(other) => SyncPublisherError::WebSocket(Box::new(other)),
        tungstenite::HandshakeError::Interrupted(_) => {
            SyncPublisherError::Handshake("websocket handshake timed out".into())
        }
    }
}

fn await_welcome(ws: &mut SyncSocket, timeout: Duration, role: DeviceRole) -> PubResult<(Welcome, Duration)> {
    let asked_at = Instant::now();
    while asked_at.elapsed() < timeout {
        match ws.read() {
            Ok(Message::Binary(bytes)) => match decode_and_sanitize_envelope(&bytes)?.payload {
                Some(EnvelopePayload::Welcome(w)) => {
                    let ok = w.protocol_version == PROTOCOL_VERSION && w.role == role as i32;
                    return ok
                        .then_some((w, asked_at.elapsed()))
                        .ok_or_else(|| SyncPublisherError::Handshake("incompatible Welcome".into()));
                }
                Some(EnvelopePayload::Error(e)) => {
                    return Err(SyncPublisherError::Handshake(format!("{}: {}", e.code, e.message)));
                }
                _ => {}
            },
            Ok(Message::Ping(_)) => _ = ws.flush(),
            Ok(Message::Close(_)) => return Err(SyncPublisherError::Handshake("hub closed before Welcome".into())),
            Ok(_) => {}
            Err(WsErr::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(err) => return Err(SyncPublisherError::WebSocket(Box::new(err))),
        }
    }
    Err(SyncPublisherError::Handshake("timed out waiting for Welcome".into()))
}

pub(crate) fn next_backoff_delay(cur: &mut Duration, min: Duration, max: Duration, rng: &mut u64) -> Duration {
    let base_ms = u64::try_from(cur.as_millis()).unwrap_or(u64::MAX).max(1);
    *cur = cur.saturating_mul(2).min(max);
    *rng = rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let z = (*rng ^ (*rng >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let j = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    Duration::from_millis(base_ms.saturating_mul(850 + ((j ^ (j >> 31)) % 301)) / 1_000).clamp(min, max)
}

pub(super) fn parse_device_role_header(raw: &str) -> Option<DeviceRole> {
    match raw.trim() {
        "view_and_approve" => Some(DeviceRole::ViewAndApprove),
        "full" => Some(DeviceRole::Full),
        _ => None,
    }
}

/// The peer of a WebSocket in a test, which sends one message in parts.
#[cfg(test)]
pub(crate) mod parts {
    use std::io::Write as _;
    use std::net::TcpStream;
    use std::time::{Duration, Instant};

    use horizon_sync_protocol::{EnvelopePayload, SyncEnvelope, encode_envelope};

    use super::{SyncSocket, SyncStream};

    /// The bytes that a hub writes for `payload`, which must be short.
    pub(crate) fn hub_frame(payload: EnvelopePayload) -> Vec<u8> {
        let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
        let len = u8::try_from(bytes.len()).expect("a short message");
        assert!(len < 126, "a longer message has another header");
        [&[0x82, len], bytes.as_slice()].concat()
    }

    /// Writes `bytes` and waits until the empty socket of `ws` holds all of them.
    pub(crate) fn deliver(peer: &mut TcpStream, ws: &SyncSocket, bytes: &[u8]) {
        arrive(peer, ws.get_ref().tcp(), bytes);
    }

    /// Writes `bytes` at a fixed point: after [`super::WsPoll::read`] started, and before its
    /// first read of the socket.
    pub(crate) fn deliver_during_the_next_read(peer: &TcpStream, ws: &mut SyncSocket, bytes: &[u8]) {
        let peer = peer.try_clone().expect("clone");
        ws.get_mut().during_the_next_read = Some((peer, bytes.to_vec()));
    }

    pub(super) fn arrive_during_a_read(stream: &mut SyncStream) {
        if let Some((mut peer, bytes)) = stream.during_the_next_read.take() {
            arrive(&mut peer, &stream.tcp, &bytes);
            stream.tcp.set_nonblocking(true).expect("nonblocking");
        }
    }

    fn arrive(peer: &mut TcpStream, socket: &TcpStream, bytes: &[u8]) {
        peer.write_all(bytes).expect("write");
        socket.set_nonblocking(false).expect("blocking");
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut held = vec![0; bytes.len()];
        while socket.peek(&mut held).expect("bytes") < bytes.len() {
            assert!(Instant::now() < deadline, "the bytes did not arrive");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{ErrorKind, Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use tungstenite::protocol::Role;
    use tungstenite::{Message, WebSocket};

    use super::parts::{deliver, deliver_during_the_next_read};
    use super::{SOCK_TOKEN, SyncSocket, SyncStream, WAKE_TOKEN, WsPoll, WsRead, WsWakeSlot};

    /// Two complete messages of a hub.
    const FIRST: [u8; 6] = [0x82, 4, 1, 2, 3, 4];
    const SECOND: [u8; 4] = [0x82, 2, 5, 6];
    const NOTHING: WsRead = WsRead::Empty { part_arrived: false };
    const PART: WsRead = WsRead::Empty { part_arrived: true };

    fn message(bytes: &'static [u8]) -> WsRead {
        WsRead::Message(Message::Binary(bytes.into()))
    }

    fn client_and_hub() -> (SyncSocket, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let client = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        let (hub, _) = listener.accept().expect("accept");
        hub.set_nodelay(true).expect("nodelay");
        (
            WebSocket::from_raw_socket(SyncStream::new(client), Role::Client, None),
            hub,
        )
    }

    #[test]
    fn sync_part_of_a_message_counts_one_time() {
        let (mut client, mut hub) = client_and_hub();
        // The header, then two parts of the content.
        for part in [&FIRST[..1], &FIRST[1..3], &FIRST[3..5]] {
            deliver(&mut hub, &client, part);
            assert_eq!(WsPoll::read(&mut client), PART);
            for _ in 0..3 {
                assert_eq!(
                    WsPoll::read(&mut client),
                    NOTHING,
                    "the same bytes must not count again"
                );
            }
        }
        deliver(&mut hub, &client, &FIRST[5..]);
        assert_eq!(WsPoll::read(&mut client), message(&FIRST[2..]));
        assert_eq!(WsPoll::read(&mut client), NOTHING);
    }

    #[test]
    fn sync_part_of_a_message_that_arrives_during_a_read_counts_one_time() {
        let (mut client, hub) = client_and_hub();
        for part in [&FIRST[..1], &FIRST[1..3]] {
            deliver_during_the_next_read(&hub, &mut client, part);
            assert_eq!(WsPoll::read(&mut client), PART);
            assert_eq!(WsPoll::read(&mut client), NOTHING);
        }
        deliver_during_the_next_read(&hub, &mut client, &FIRST[3..]);
        assert_eq!(WsPoll::read(&mut client), message(&FIRST[2..]));
    }

    #[test]
    fn sync_bytes_that_a_read_writes_are_no_sign_of_life() {
        let (mut client, mut hub) = client_and_hub();
        deliver(&mut hub, &client, &[0x89, 0]);
        assert_eq!(WsPoll::read(&mut client), WsRead::Message(Message::Ping("".into())));
        // This read writes the answer to the ping: a header of two bytes and a mask.
        assert_eq!(WsPoll::read(&mut client), NOTHING);
        hub.set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let mut pong = [0; 6];
        hub.read_exact(&mut pong).expect("the answer");
        assert_eq!(pong[..2], [0x8a, 0x80]);
    }

    #[test]
    fn sync_message_in_the_buffer_is_read_while_the_socket_is_empty() {
        let (mut client, mut hub) = client_and_hub();
        deliver(&mut hub, &client, &[&FIRST[..], &SECOND, &FIRST[..3]].concat());
        assert_eq!(WsPoll::read(&mut client), message(&FIRST[2..]));
        // The first read took all bytes, so the second message is only in the WebSocket.
        let peeked = client.get_ref().tcp().peek(&mut [0]).map_err(|e| e.kind());
        assert_eq!(peeked, Err(ErrorKind::WouldBlock));
        assert_eq!(WsPoll::read(&mut client), message(&SECOND[2..]));
        assert_eq!(
            WsPoll::read(&mut client),
            NOTHING,
            "these bytes came with the first message"
        );
        deliver(&mut hub, &client, &FIRST[3..]);
        assert_eq!(WsPoll::read(&mut client), message(&FIRST[2..]));
    }

    #[test]
    fn sync_read_without_bytes_does_not_wait() {
        let (mut client, _hub) = client_and_hub();
        // The state after a write: the socket blocks, and a read waits for the read timeout.
        client.get_ref().tcp().set_nonblocking(false).expect("blocking");
        client
            .get_ref()
            .tcp()
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let started = Instant::now();
        assert_eq!(WsPoll::read(&mut client), NOTHING);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "waited {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn sync_end_of_a_connection_is_no_sign_of_life() {
        for reset in [false, true] {
            let (mut client, mut hub) = client_and_hub();
            deliver(&mut hub, &client, &FIRST[..3]);
            assert_eq!(WsPoll::read(&mut client), PART);
            if reset {
                socket2::SockRef::from(&hub)
                    .set_linger(Some(Duration::ZERO))
                    .expect("linger");
            }
            drop(hub);
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match WsPoll::read(&mut client) {
                    WsRead::Ended => break,
                    other => assert_eq!(other, NOTHING, "reset: {reset}"),
                }
                assert!(Instant::now() < deadline, "the end was not seen, reset: {reset}");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    #[test]
    fn wake_slot_wakes_poll_immediately_and_clears_on_guard_drop() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let client = TcpStream::connect(addr).expect("connect");
        let (_server, _) = listener.accept().expect("accept");

        let poll = mio::Poll::new().expect("poll");
        let waker = Arc::new(mio::Waker::new(poll.registry(), WAKE_TOKEN).expect("waker"));
        let mut mio_stream = mio::net::TcpStream::from_std(client);
        poll.registry()
            .register(&mut mio_stream, SOCK_TOKEN, mio::Interest::READABLE)
            .expect("register");

        let slot = WsWakeSlot::default();
        let guard = slot.attach(waker);

        let mut ws_poll = WsPoll {
            poll,
            events: mio::Events::with_capacity(8),
            waker: Arc::new(mio::Waker::new(mio::Poll::new().expect("p").registry(), WAKE_TOKEN).expect("w")),
            _mio_stream: mio_stream,
        };

        // Pre-signal the wake slot before wait: poll must return immediately instead of blocking 2 s.
        slot.wake();
        let started = Instant::now();
        ws_poll.wait(Some(Duration::from_secs(2)));
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "poll did not wake promptly on WsWakeSlot::wake: {:?}",
            started.elapsed()
        );

        drop(guard);
        // After guard drop, wake is a safe no-op.
        slot.wake();
    }

    #[test]
    fn socket_readability_wakes_poll_promptly() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let client = TcpStream::connect(addr).expect("connect");
        let (mut server, _) = listener.accept().expect("accept");

        let poll = mio::Poll::new().expect("poll");
        let waker = Arc::new(mio::Waker::new(poll.registry(), WAKE_TOKEN).expect("waker"));
        let mut mio_stream = mio::net::TcpStream::from_std(client);
        poll.registry()
            .register(&mut mio_stream, SOCK_TOKEN, mio::Interest::READABLE)
            .expect("register");
        let mut ws_poll = WsPoll {
            poll,
            events: mio::Events::with_capacity(8),
            waker,
            _mio_stream: mio_stream,
        };

        server.write_all(b"x").expect("write");
        let started = Instant::now();
        ws_poll.wait(Some(Duration::from_secs(2)));
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "poll did not wake promptly on socket bytes: {:?}",
            started.elapsed()
        );
    }
}
