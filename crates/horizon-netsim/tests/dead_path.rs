//! Behavior of a link that a caller makes dead, silent or different while it runs.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use horizon_netsim::{Clock, ConnectionCounts, LinkMetrics, LinkProxy, NetworkProfile, ProfileName, ProxyConfig};
use socket2::{Domain, SockAddr, Socket, Type};

const SOON: Duration = Duration::from_secs(5);
const SILENCE: Duration = Duration::from_millis(300);

struct SteppedClock(AtomicU64);

impl SteppedClock {
    fn advance(&self, by: Duration) {
        let by_ns = u64::try_from(by.as_nanos()).expect("short step");
        self.0.fetch_add(by_ns, Ordering::AcqRel);
    }
}

impl Clock for SteppedClock {
    fn now_ns(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    fn max_wait_slice(&self) -> Option<Duration> {
        Some(Duration::from_millis(1))
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + SOON;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn start_proxy(profile: NetworkProfile) -> (LinkProxy, TcpListener) {
    let target = TcpListener::bind("127.0.0.1:0").expect("bind target");
    let addr = target.local_addr().expect("target addr");
    let proxy = LinkProxy::start(ProxyConfig::for_target(addr, profile)).expect("start proxy");
    (proxy, target)
}

/// Opens a connection through the proxy and returns both of its ends.
fn open_pair(proxy: &LinkProxy, target: &TcpListener) -> (TcpStream, TcpStream) {
    let client = TcpStream::connect(proxy.local_addr()).expect("connect");
    let (server, _) = target.accept().expect("accept");
    for end in [&client, &server] {
        end.set_read_timeout(Some(SOON)).expect("read timeout");
    }
    (client, server)
}

fn assert_carries(mut from: &TcpStream, mut to: &TcpStream, bytes: &[u8]) {
    from.write_all(bytes).expect("send");
    let mut received = vec![0; bytes.len()];
    to.read_exact(&mut received).expect("receive");
    assert_eq!(received, bytes);
}

/// The socket is open and gives no byte.
fn assert_silent(mut socket: &TcpStream) {
    socket.set_read_timeout(Some(SILENCE)).expect("read timeout");
    let err = socket.read(&mut [0u8; 1]).expect_err("neither data nor a close");
    assert!(
        matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
        "{err}"
    );
    socket.set_read_timeout(Some(SOON)).expect("read timeout");
}

/// Offers 8 MiB and returns how much the sender could write before it blocked.
fn offer_8_mib(mut sender: &TcpStream) -> usize {
    sender.set_write_timeout(Some(SILENCE)).expect("write timeout");
    // A fixed size, so that the kernel of the sender does not hide what the proxy holds.
    socket2::SockRef::from(sender)
        .set_send_buffer_size(16 * 1024)
        .expect("send buffer");
    let piece = [7u8; 4096];
    let mut accepted = 0;
    while accepted < 8 * 1024 * 1024 {
        match sender.write(&piece) {
            Ok(n) => accepted += n,
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
            Err(err) => panic!("sender failed: {err}"),
        }
    }
    accepted
}

#[test]
fn a_freeze_of_five_seconds_keeps_all_bytes_in_order() {
    let clock = Arc::new(SteppedClock(AtomicU64::new(0)));
    let metrics = Arc::new(LinkMetrics::with_clock(Arc::clone(&clock) as Arc<dyn Clock>));
    let target = TcpListener::bind("127.0.0.1:0").expect("bind target");
    let addr = target.local_addr().expect("target addr");
    let proxy = LinkProxy::start(ProxyConfig::for_target(addr, ProfileName::Clean.profile()).with_metrics(metrics))
        .expect("start proxy");
    let (client, server) = open_pair(&proxy, &target);
    assert_carries(&client, &server, b"before");

    proxy.freeze();
    let sent: Vec<u8> = (0..1_000_000_u32).map(|n| n.to_le_bytes()[(n % 3) as usize]).collect();
    (&client).write_all(&sent).expect("the link takes the bytes");
    (&server).write_all(b"answer").expect("the link takes the answer");
    clock.advance(Duration::from_secs(5));
    assert_silent(&server);
    assert_silent(&client);

    // The senders try again 0.2, 0.6, 1.4, 3.0 and 6.2 s after the first time.
    proxy.unfreeze();
    assert_silent(&server);
    clock.advance(Duration::from_millis(1_200));
    let mut received = vec![0; sent.len()];
    (&server).read_exact(&mut received).expect("held bytes");
    assert!(received == sent, "the held bytes changed or lost their order");
    let mut answer = [0u8; 6];
    (&client).read_exact(&mut answer).expect("held answer");
    assert_eq!(&answer, b"answer");
}

#[test]
fn a_new_connection_waits_for_the_end_of_a_freeze() {
    let (proxy, target) = start_proxy(ProfileName::Clean.profile());
    proxy.freeze();
    let mut client = TcpStream::connect(proxy.local_addr()).expect("connect");
    client.write_all(b"hello").expect("send");
    wait_until("the held bytes", || proxy.scheduled_bytes() == 5);
    target.set_nonblocking(true).expect("nonblocking");
    std::thread::sleep(SILENCE);
    assert_eq!(
        target.accept().expect_err("no connection").kind(),
        ErrorKind::WouldBlock
    );

    proxy.unfreeze();
    target.set_nonblocking(false).expect("blocking");
    let (mut server, _) = target.accept().expect("accept");
    server.set_nonblocking(false).expect("blocking");
    let mut received = [0u8; 5];
    server.read_exact(&mut received).expect("receive");
    assert_eq!(&received, b"hello");
}

#[test]
fn a_client_that_gave_up_in_a_freeze_never_reaches_the_target() {
    let (proxy, target) = start_proxy(ProfileName::Clean.profile());
    proxy.freeze();
    drop(TcpStream::connect(proxy.local_addr()).expect("connect"));
    std::thread::sleep(SILENCE);
    wait_until("the end of the connection", || proxy.connection_counts().live == 0);
    proxy.unfreeze();

    let (client, server) = open_pair(&proxy, &target);
    assert_carries(&client, &server, b"second");
    assert_eq!(proxy.stats().connections, 1);
}

#[test]
fn a_request_with_a_half_close_after_a_freeze_reaches_the_target() {
    let (proxy, target) = start_proxy(ProfileName::Clean.profile());
    proxy.freeze();
    let mut client = TcpStream::connect(proxy.local_addr()).expect("connect");
    wait_until("the connection", || proxy.connection_counts().live == 1);
    proxy.unfreeze();
    client.write_all(b"request").expect("send");
    client.shutdown(Shutdown::Write).expect("half-close");

    client.set_read_timeout(Some(SOON)).expect("read timeout");
    let answer = std::thread::spawn(move || {
        let mut answer = Vec::new();
        client.read_to_end(&mut answer).map(|_| answer)
    });
    target.set_nonblocking(true).expect("nonblocking");
    let mut accepted = None;
    wait_until("the target", || {
        accepted = target.accept().ok();
        accepted.is_some()
    });
    let (mut server, _) = accepted.expect("accepted");
    server.set_nonblocking(false).expect("blocking");
    server.set_read_timeout(Some(SOON)).expect("read timeout");
    let mut request = Vec::new();
    server.read_to_end(&mut request).expect("receive");
    assert_eq!(request, b"request");
    server.write_all(b"answer").expect("send");
    drop(server);
    assert_eq!(answer.join().expect("client").expect("receive"), b"answer");
}

#[test]
fn a_strand_silences_the_old_connection_and_serves_a_new_one() {
    let (proxy, target) = start_proxy(ProfileName::Clean.profile());
    let (old_client, old_server) = open_pair(&proxy, &target);
    assert_carries(&old_client, &old_server, b"before");

    proxy.strand();
    let (client, server) = open_pair(&proxy, &target);
    assert_carries(&client, &server, b"up");
    assert_carries(&server, &client, b"down");

    (&old_client).write_all(b"lost").expect("a dead path takes bytes");
    (&old_server).write_all(b"lost").expect("a dead path takes bytes");
    proxy.sever_once();
    proxy.unfreeze();
    assert_silent(&old_server);
    assert_silent(&old_client);
    wait_until("the closed connection", || {
        proxy.connection_counts() == ConnectionCounts { live: 0, stranded: 1 }
    });

    proxy.shutdown();
    let end = (&old_client).read(&mut [0u8; 1]);
    assert!(!matches!(end, Ok(1)), "a stranded connection never delivers a byte");
}

#[test]
fn a_sender_on_a_dead_path_blocks_at_the_byte_limit() {
    // A lane holds 64 KiB and one round trip with a rate, and 4 MiB without one. The rest
    // is in the buffers of the kernel. macOS announces a receive window of 326,640 bytes
    // before the proxy can size the accepted socket.
    let rated_limit = if cfg!(target_vendor = "apple") { 512 } else { 256 } * 1024;
    for (name, limit) in [
        (ProfileName::WeakCell, rated_limit),
        (ProfileName::Clean, 6 * 1024 * 1024),
    ] {
        for kill in [LinkProxy::freeze, LinkProxy::strand] {
            let (proxy, target) = start_proxy(name.profile());
            let (client, _server) = open_pair(&proxy, &target);
            kill(&proxy);
            let accepted = offer_8_mib(&client);
            println!("{}: blocked after {accepted} bytes", name.as_str());
            assert!(accepted < limit, "{}: {accepted} bytes", name.as_str());
        }
    }
}

#[test]
fn a_sever_closes_a_connection_whose_receiver_does_not_read() {
    let (proxy, target) = start_proxy(ProfileName::Clean.profile());
    let (client, _server) = open_pair(&proxy, &target);
    offer_8_mib(&client);
    proxy.sever_once();
    wait_until("the closed connection", || {
        proxy.connection_counts() == ConnectionCounts::default()
    });
}

#[test]
fn a_new_profile_changes_open_and_new_connections() {
    let slow = NetworkProfile {
        delay_ms: 1_000,
        ..ProfileName::Clean.profile()
    };
    let (proxy, target) = start_proxy(ProfileName::Clean.profile());
    let (client, server) = open_pair(&proxy, &target);
    assert_carries(&client, &server, b"fast");

    proxy.set_profile(slow);
    let (late_client, late_server) = open_pair(&proxy, &target);
    for (from, to) in [(&client, &server), (&late_client, &late_server)] {
        let mut from = from;
        from.write_all(b"slow").expect("send");
        assert_silent(to);
    }

    proxy.set_profile(ProfileName::Clean.profile());
    let (client, server) = open_pair(&proxy, &target);
    assert_carries(&client, &server, b"fast again");
}

#[test]
fn a_target_that_does_not_answer_holds_no_other_client() {
    // A listener with a full backlog leaves a connect without an answer.
    let target = Socket::new(Domain::IPV4, Type::STREAM, None).expect("socket");
    target
        .bind(&SockAddr::from(SocketAddr::from(([127, 0, 0, 1], 0))))
        .expect("bind");
    target.listen(0).expect("listen");
    let addr = target.local_addr().expect("addr").as_socket().expect("ip");
    let fill: Vec<Socket> = (0..4)
        .map(|_| {
            let socket = Socket::new(Domain::IPV4, Type::STREAM, None).expect("socket");
            socket.set_nonblocking(true).expect("nonblocking");
            let _ = socket.connect(&SockAddr::from(addr));
            socket
        })
        .collect();

    let proxy = LinkProxy::start(ProxyConfig::for_target(addr, ProfileName::Clean.profile())).expect("start proxy");
    let clients = [(); 3].map(|()| TcpStream::connect(proxy.local_addr()).expect("connect"));
    let started = Instant::now();
    wait_until("three waiting clients", || proxy.connection_counts().live == 3);
    assert!(started.elapsed() < Duration::from_secs(2));
    drop((clients, fill));
}
