//! A sender on a slow link must feel the link, not the buffers of the proxy.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use horizon_netsim::{LinkProxy, NetworkProfile, ProfileName, ProxyConfig};
use socket2::SockRef;

/// A fixed size, so that the kernel of the sender does not hide what the proxy holds.
const SENDER_BUFFER_BYTES: usize = 16 * 1024;

/// Bytes that a sender can put into buffers before it feels a slow link.
///
/// macOS announces a receive window of 20 loopback segments (326,640 bytes) before the proxy
/// can size the accepted socket. No setting of the listener changes that.
const HELD_BYTES_LIMIT: usize = if cfg!(target_vendor = "apple") { 512 } else { 256 } * 1024;

/// What a sender saw that offered data all the time.
#[derive(Debug)]
struct SenderView {
    /// Bytes that it could write before the first refusal.
    accepted_at_first_block: usize,
    /// Longest time without one accepted byte after that.
    longest_pause: Duration,
}

fn slow_profile(rate_kbit: u64) -> NetworkProfile {
    NetworkProfile {
        name: ProfileName::Clean,
        delay_ms: 50,
        jitter_ms: 0,
        loss_permille: 0,
        rate_down_kbit: Some(rate_kbit),
        rate_up_kbit: Some(rate_kbit),
        gap: None,
    }
}

/// Starts a target that reads everything and answers nothing.
fn start_sink() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind sink");
    let addr = listener.local_addr().expect("sink addr");
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = vec![0u8; 65_536];
        while stream.read(&mut buf).is_ok_and(|n| n > 0) {}
    });
    addr
}

fn offer_data(proxy: &LinkProxy, watch_for: Duration) -> SenderView {
    let mut sender = TcpStream::connect(proxy.local_addr()).expect("connect");
    SockRef::from(&sender)
        .set_send_buffer_size(SENDER_BUFFER_BYTES)
        .expect("send buffer");
    sender.set_nonblocking(true).expect("nonblocking");
    let piece = [0x5au8; 512];
    let mut accepted = 0;
    let mut accepted_at_first_block = None;
    let mut last_accepted = Instant::now();
    let mut longest_pause = Duration::ZERO;
    let mut watch_until = None;
    while watch_until.is_none_or(|until| Instant::now() < until) {
        match sender.write(&piece) {
            Ok(n) => {
                accepted += n;
                if watch_until.is_some() {
                    longest_pause = longest_pause.max(last_accepted.elapsed());
                }
                last_accepted = Instant::now();
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                if last_accepted.elapsed() > Duration::from_millis(100) && watch_until.is_none() {
                    accepted_at_first_block = Some(accepted);
                    watch_until = Some(Instant::now() + watch_for);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(err) => panic!("sender failed: {err}"),
        }
    }
    SenderView {
        accepted_at_first_block: accepted_at_first_block.expect("the sender blocks"),
        longest_pause: longest_pause.max(last_accepted.elapsed()),
    }
}

fn check_slow_link(rate_kbit: u64, longest_allowed_pause: Duration) {
    let proxy = LinkProxy::start(ProxyConfig::for_target(start_sink(), slow_profile(rate_kbit))).expect("start proxy");
    let view = offer_data(&proxy, Duration::from_secs(8));
    println!("{rate_kbit} kbit/s: {view:?}");
    assert!(
        view.accepted_at_first_block < HELD_BYTES_LIMIT,
        "the sender put {} bytes into buffers before it felt the link",
        view.accepted_at_first_block
    );
    if cfg!(target_vendor = "apple") {
        // The sender gets no room until the receiver has read most of the first window. At
        // these rates that takes longer than this test, so the pause has no useful limit.
        return;
    }
    assert!(
        view.longest_pause <= longest_allowed_pause,
        "the sender got no room for {:?}",
        view.longest_pause
    );
}

/// Sends more than all buffers hold and returns the time until the last byte arrives.
fn time_to_carry(mut from: TcpStream, mut to: TcpStream, bytes: usize) -> Duration {
    let started = Instant::now();
    let writer = std::thread::spawn(move || {
        from.write_all(&vec![0x5a; bytes]).expect("send");
        from
    });
    to.set_read_timeout(Some(Duration::from_secs(1))).expect("read timeout");
    let mut buf = vec![0u8; 65_536];
    let mut received = 0;
    while received < bytes {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "only {received} of {bytes} bytes arrived in 20 s"
        );
        match to.read(&mut buf) {
            Ok(0) => panic!("the link closed after {received} bytes"),
            Ok(n) => received += n,
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(err) => panic!("receiver failed: {err}"),
        }
    }
    let elapsed = started.elapsed();
    drop(writer.join().expect("writer"));
    elapsed
}

/// Buffers that are too small for one segment pass the other tests, but the link then
/// carries only a small part of its rate.
#[test]
fn small_buffers_do_not_make_a_link_slower_than_its_rate() {
    // 1 MB at 2 Mbit/s takes 4 s. That is much more than the first window of each system.
    for up in [true, false] {
        let target = TcpListener::bind("127.0.0.1:0").expect("bind target");
        let addr = target.local_addr().expect("target addr");
        let proxy = LinkProxy::start(ProxyConfig::for_target(addr, slow_profile(2_000))).expect("start proxy");
        let client = TcpStream::connect(proxy.local_addr()).expect("connect");
        let (server, _) = target.accept().expect("accept");
        let (from, to) = if up { (client, server) } else { (server, client) };
        let elapsed = time_to_carry(from, to, 1_000_000);
        println!("up {up}: 1 MB at 2 Mbit/s in {elapsed:?}");
        assert!(
            elapsed > Duration::from_secs(3),
            "up {up}: faster than the rate, {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(6),
            "up {up}: slower than the rate, {elapsed:?}"
        );
    }
}

#[test]
fn a_sender_on_a_slow_link_gets_room_in_small_steps() {
    check_slow_link(120, Duration::from_millis(800));
}

#[test]
fn a_sender_on_a_very_slow_link_gets_room_in_small_steps() {
    check_slow_link(24, Duration::from_millis(3_000));
}
