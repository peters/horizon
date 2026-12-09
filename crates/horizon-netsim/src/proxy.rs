//! Userspace TCP link simulator proxy.
//!
//! Forwards opaque TCP byte streams between a local listener and a target address,
//! applying a [`NetworkProfile`] per direction without requiring root privileges.

use std::collections::HashMap;
use std::fmt;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::NetSimError;
use crate::model::{
    ChunkDecision, Clock, DirectionShaper, LinkMeasurements, LinkMetrics, LinkMetricsGuard, LinkStateSnapshot,
    ns_to_duration,
};
use crate::profile::{Direction, GapSchedule, NetworkProfile};

/// Default loopback listen address for the CLI binary.
pub const DEFAULT_LISTEN_ADDR: &str = "127.0.0.1:18787";
/// Default deterministic PRNG seed.
pub const DEFAULT_SEED: u64 = 1;
/// Maximum number of concurrent proxied TCP connections.
pub const DEFAULT_MAX_CONNECTIONS: usize = 128;

const READ_BUF_BYTES: usize = 16_384;
/// Chunks a direction may hold in flight. A full queue blocks the reader, so the sender
/// feels TCP back pressure as on a real link instead of an unbounded buffer.
const MAX_QUEUED_CHUNKS: usize = 256;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const WAKE_CONNECT_TIMEOUT: Duration = Duration::from_millis(50);

/// Configuration for [`LinkProxy`].
#[derive(Debug, Clone)]
pub struct ProxyConfig {
    /// Local address to bind (defaults to loopback `127.0.0.1:0` in `for_target`).
    pub listen_addr: String,
    /// Upstream target `host:port` to forward connections to.
    pub target_addr: String,
    /// Network impairment profile applied to each connection.
    pub profile: NetworkProfile,
    /// Seed for deterministic jitter and loss-stall decisions.
    pub seed: u64,
    /// Periodic gap schedule (defaults to `profile.gap`; set to `None` to disable gaps).
    pub gap: Option<GapSchedule>,
    /// Maximum concurrent TCP connections accepted by the proxy.
    pub max_connections: usize,
    /// When `true`, accept at most one TCP connection and close the listener immediately.
    pub single_connection: bool,
    /// Optional shared metrics collector so counters persist across reconnects and schedule steps.
    pub metrics: Option<Arc<LinkMetrics>>,
}

impl ProxyConfig {
    /// Creates a loopback config bound to an ephemeral port (`127.0.0.1:0`) forwarding to `target`.
    #[must_use]
    pub fn for_target(target: SocketAddr, profile: NetworkProfile) -> Self {
        Self {
            listen_addr: "127.0.0.1:0".to_owned(),
            target_addr: target.to_string(),
            profile,
            seed: DEFAULT_SEED,
            gap: profile.gap,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            single_connection: false,
            metrics: None,
        }
    }

    /// Attaches a shared [`LinkMetrics`] collector to this proxy.
    #[must_use]
    pub fn with_metrics(mut self, metrics: Arc<LinkMetrics>) -> Self {
        self.metrics = Some(metrics);
        self
    }

    /// Restricts the listener to accept exactly one connection and then close.
    #[must_use]
    pub const fn with_single_connection(mut self) -> Self {
        self.single_connection = true;
        self.max_connections = 1;
        self
    }

    /// Sets an explicit listen address.
    #[must_use]
    pub fn with_listen_addr(mut self, addr: impl Into<String>) -> Self {
        self.listen_addr = addr.into();
        self
    }

    /// Sets the deterministic PRNG seed.
    #[must_use]
    pub const fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Overrides the periodic gap schedule (`None` disables periodic gaps).
    #[must_use]
    pub const fn with_gap(mut self, gap: Option<GapSchedule>) -> Self {
        self.gap = gap;
        self
    }
}

/// Cumulative traffic counters reported by [`LinkProxy::stats`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkStats {
    /// Total accepted TCP connections.
    ///
    /// - Basis: traffic.
    /// - Unit: accepted proxied TCP connections.
    /// - When recorded: at TCP accept time, after upstream connect succeeds.
    pub connections: u64,
    /// Bytes forwarded from client to target.
    ///
    /// - Basis: traffic.
    /// - Unit: payload bytes.
    /// - When recorded: at delivery time, after destination `write_all` + `flush` succeed.
    pub bytes_up: u64,
    /// Bytes forwarded from target to client.
    ///
    /// - Basis: traffic.
    /// - Unit: payload bytes.
    /// - When recorded: at delivery time, after destination `write_all` + `flush` succeed.
    pub bytes_down: u64,
    /// Simulated RTO stalls in the client -> target direction.
    ///
    /// - Basis: traffic.
    /// - Unit: stalled chunks delivered.
    /// - When recorded: at delivery time, after destination `write_all` + `flush` succeed.
    pub stalls_up: u64,
    /// Simulated RTO stalls in the target -> client direction.
    ///
    /// - Basis: traffic.
    /// - Unit: stalled chunks delivered.
    /// - When recorded: at delivery time, after destination `write_all` + `flush` succeed.
    pub stalls_down: u64,
    /// Periodic gap windows encountered by delivered traffic on this proxy.
    ///
    /// - Basis: traffic.
    /// - Unit: per-shaper gap entries delivered.
    /// - When recorded: at delivery time, after destination `write_all` + `flush` succeed.
    pub gaps: u64,
}

impl LinkStats {
    /// Total forwarded bytes across both directions.
    #[must_use]
    pub const fn total_bytes(self) -> u64 {
        self.bytes_up.saturating_add(self.bytes_down)
    }

    /// Total simulated RTO stalls across both directions.
    #[must_use]
    pub const fn total_stalls(self) -> u64 {
        self.stalls_up.saturating_add(self.stalls_down)
    }
}

impl fmt::Display for LinkStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "conns={} bytes={} (up={} down={}) stalls={} (up={} down={}) gaps={}",
            self.connections,
            self.total_bytes(),
            self.bytes_up,
            self.bytes_down,
            self.total_stalls(),
            self.stalls_up,
            self.stalls_down,
            self.gaps,
        )
    }
}

struct WakeState {
    stop: bool,
    blackout: bool,
}

struct ProxyCtrl {
    profile: NetworkProfile,
    seed: u64,
    gap: Option<GapSchedule>,
    max_connections: usize,
    single_connection: bool,
    clock: Arc<dyn Clock>,
    stalls_enabled: AtomicBool,
    stop: AtomicBool,
    listener_closed: AtomicBool,
    blackout: AtomicBool,
    next_conn_id: AtomicU64,
    connections: AtomicU64,
    bytes_up: AtomicU64,
    bytes_down: AtomicU64,
    stalls_up: AtomicU64,
    stalls_down: AtomicU64,
    gaps: AtomicU64,
    scheduled_chunks: AtomicU64,
    metrics: LinkMetricsGuard,
    wake_mu: Mutex<WakeState>,
    wake_cv: Condvar,
    sockets: Mutex<HashMap<u64, (TcpStream, TcpStream)>>,
}

impl ProxyCtrl {
    fn new(config: &ProxyConfig) -> Result<Self, NetSimError> {
        let collector = config.metrics.clone().unwrap_or_else(|| Arc::new(LinkMetrics::new()));
        let metrics = collector.attach(LinkStateSnapshot {
            gap: config.gap,
            manual_blackout: false,
            awaiting_first_frame: false,
        })?;
        let clock = metrics.clock();
        Ok(Self {
            profile: config.profile,
            seed: config.seed,
            gap: config.gap,
            max_connections: config.max_connections.max(1),
            single_connection: config.single_connection,
            clock,
            stalls_enabled: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            listener_closed: AtomicBool::new(false),
            blackout: AtomicBool::new(false),
            next_conn_id: AtomicU64::new(0),
            connections: AtomicU64::new(0),
            bytes_up: AtomicU64::new(0),
            bytes_down: AtomicU64::new(0),
            stalls_up: AtomicU64::new(0),
            stalls_down: AtomicU64::new(0),
            gaps: AtomicU64::new(0),
            scheduled_chunks: AtomicU64::new(0),
            metrics,
            wake_mu: Mutex::new(WakeState {
                stop: false,
                blackout: false,
            }),
            wake_cv: Condvar::new(),
            sockets: Mutex::new(HashMap::new()),
        })
    }

    fn stats(&self) -> LinkStats {
        LinkStats {
            connections: self.connections.load(Ordering::Relaxed),
            bytes_up: self.bytes_up.load(Ordering::Relaxed),
            bytes_down: self.bytes_down.load(Ordering::Relaxed),
            stalls_up: self.stalls_up.load(Ordering::Relaxed),
            stalls_down: self.stalls_down.load(Ordering::Relaxed),
            gaps: self.gaps.load(Ordering::Relaxed),
        }
    }

    fn sever_all(&self) {
        let mut guard = self.sockets.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for (_, (client, upstream)) in guard.drain() {
            let _ = client.shutdown(Shutdown::Both);
            let _ = upstream.shutdown(Shutdown::Both);
        }
    }

    fn remove_conn(&self, conn_id: u64) {
        let mut guard = self.sockets.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(&conn_id);
    }

    fn is_closed(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.blackout.load(Ordering::Acquire)
    }

    /// Sleeps until `target_ns` on `self.clock`, waking immediately on stop or blackout.
    fn wait_until_ns(&self, target_ns: u64) -> bool {
        loop {
            let now = self.clock.now_ns();
            if now >= target_ns {
                return !self.is_closed();
            }
            let remaining = ns_to_duration(target_ns - now);
            let wait_for = match self.clock.max_wait_slice() {
                Some(cap) => remaining.min(cap),
                None => remaining,
            };
            let guard = self.wake_mu.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.stop || guard.blackout {
                return false;
            }
            let (guard, _) = self
                .wake_cv
                .wait_timeout(guard, wait_for)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.stop || guard.blackout {
                return false;
            }
        }
    }
}

/// Running userspace TCP link simulator proxy.
///
/// Dropping the handle stops the listener and severs active proxy connections.
pub struct LinkProxy {
    addr: SocketAddr,
    ctrl: Arc<ProxyCtrl>,
}

impl LinkProxy {
    /// Binds the local listener and starts forwarding connections to `config.target_addr`.
    ///
    /// # Errors
    /// Returns [`NetSimError`] if the target cannot be resolved, the listener cannot bind,
    /// or `config.metrics` already has an active attached owner.
    pub fn start(config: ProxyConfig) -> Result<Self, NetSimError> {
        let target_addr = config
            .target_addr
            .to_socket_addrs()
            .map_err(|source| NetSimError::ResolveTarget {
                target: config.target_addr.clone(),
                source,
            })?
            .next()
            .ok_or_else(|| NetSimError::ResolveTarget {
                target: config.target_addr.clone(),
                source: std::io::Error::new(std::io::ErrorKind::AddrNotAvailable, "no socket address resolved"),
            })?;

        let listener = TcpListener::bind(&config.listen_addr).map_err(|source| NetSimError::BindListener {
            addr: config.listen_addr.clone(),
            source,
        })?;
        let addr = listener.local_addr().map_err(NetSimError::LocalAddr)?;
        let ctrl = Arc::new(ProxyCtrl::new(&config)?);
        let bg = Arc::clone(&ctrl);

        std::thread::Builder::new()
            .name("horizon-netsim-accept".to_owned())
            .spawn(move || accept_loop(listener, target_addr, &bg))
            .map_err(|source| NetSimError::BindListener {
                addr: config.listen_addr,
                source,
            })?;

        Ok(Self { addr, ctrl })
    }

    /// Returns the actual bound local socket address.
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns a snapshot of cumulative traffic, stall, and gap counters.
    #[must_use]
    pub fn stats(&self) -> LinkStats {
        self.ctrl.stats()
    }

    /// Returns a snapshot of detailed per-direction measurements and delay percentiles.
    #[must_use]
    pub fn measurements(&self) -> LinkMeasurements {
        self.ctrl.metrics.snapshot()
    }

    /// Returns a shared handle to this proxy's metrics collector.
    #[must_use]
    pub fn metrics(&self) -> Arc<LinkMetrics> {
        self.ctrl.metrics.collector()
    }

    /// Returns the number of chunks read and enqueued for scheduled delivery (for deterministic test synchronization).
    #[must_use]
    pub fn scheduled_chunks(&self) -> u64 {
        self.ctrl.scheduled_chunks.load(Ordering::Acquire)
    }

    /// Enables or disables a manual full blackout (severs active sockets and refuses new ones).
    pub fn set_blackout(&self, down: bool) {
        if self.ctrl.stop.load(Ordering::Acquire) {
            return;
        }
        self.ctrl.blackout.store(down, Ordering::Release);
        self.ctrl.metrics.set_manual_blackout(down);
        {
            let mut guard = self
                .ctrl
                .wake_mu
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.blackout = down;
            self.ctrl.wake_cv.notify_all();
        }
        if down {
            self.ctrl.sever_all();
        }
    }

    /// Severs all currently active sockets once without keeping blackout enabled.
    pub fn sever_once(&self) {
        self.ctrl.sever_all();
    }

    /// Enables or disables simulated RTO retransmission stalls at runtime.
    pub fn set_stalls_enabled(&self, enabled: bool) {
        self.ctrl.stalls_enabled.store(enabled, Ordering::Relaxed);
    }

    /// Stops the proxy listener and severs active connections.
    pub fn shutdown(&self) {
        let already_stopped = self.ctrl.stop.swap(true, Ordering::AcqRel);
        if already_stopped {
            return;
        }
        self.ctrl.metrics.detach();
        {
            let mut guard = self
                .ctrl
                .wake_mu
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.stop = true;
            self.ctrl.wake_cv.notify_all();
        }
        self.ctrl.sever_all();
        if !self.ctrl.listener_closed.load(Ordering::Acquire) {
            let wake_addr = if self.addr.ip().is_unspecified() {
                SocketAddr::from(([127, 0, 0, 1], self.addr.port()))
            } else {
                self.addr
            };
            let _ = TcpStream::connect_timeout(&wake_addr, WAKE_CONNECT_TIMEOUT);
        }
    }
}

impl Drop for LinkProxy {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn accept_loop(listener: TcpListener, target_addr: SocketAddr, ctrl: &Arc<ProxyCtrl>) {
    loop {
        let Ok((client, _)) = listener.accept() else {
            if ctrl.stop.load(Ordering::Acquire) {
                break;
            }
            continue;
        };
        if ctrl.stop.load(Ordering::Acquire) {
            let _ = client.shutdown(Shutdown::Both);
            break;
        }
        if ctrl.single_connection {
            // Stop listening immediately so no second local process can connect.
            drop(listener);
            ctrl.listener_closed.store(true, Ordering::Release);
            handle_accepted(client, target_addr, ctrl);
            return;
        }
        handle_accepted(client, target_addr, ctrl);
    }
    ctrl.listener_closed.store(true, Ordering::Release);
}

fn handle_accepted(client: TcpStream, target_addr: SocketAddr, ctrl: &Arc<ProxyCtrl>) {
    if ctrl.blackout.load(Ordering::Acquire) {
        let _ = client.shutdown(Shutdown::Both);
        return;
    }
    {
        let guard = ctrl.sockets.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.len() >= ctrl.max_connections {
            let _ = client.shutdown(Shutdown::Both);
            return;
        }
    }
    let Ok(upstream) = TcpStream::connect_timeout(&target_addr, CONNECT_TIMEOUT) else {
        let _ = client.shutdown(Shutdown::Both);
        return;
    };
    let _ = client.set_nodelay(true);
    let _ = upstream.set_nodelay(true);

    let (Ok(client_r), Ok(client_w), Ok(up_r), Ok(up_w)) = (
        client.try_clone(),
        client.try_clone(),
        upstream.try_clone(),
        upstream.try_clone(),
    ) else {
        return;
    };

    let conn_id = ctrl.next_conn_id.fetch_add(1, Ordering::Relaxed);
    ctrl.connections.fetch_add(1, Ordering::Relaxed);
    ctrl.metrics.record_connection();
    {
        let mut guard = ctrl.sockets.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(conn_id, (client, upstream));
    }

    let conn_seed = ctrl.seed.wrapping_add(conn_id.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let conn = Arc::new(ConnState {
        id: conn_id,
        seed: conn_seed,
        open_directions: AtomicU8::new(2),
    });
    spawn_direction(client_r, up_w, Direction::Up, Arc::clone(&conn), Arc::clone(ctrl));
    spawn_direction(up_r, client_w, Direction::Down, conn, Arc::clone(ctrl));
}

struct ConnState {
    id: u64,
    seed: u64,
    open_directions: AtomicU8,
}

impl ConnState {
    /// Marks one direction as finished; the connection leaves the table after both.
    fn finish_direction(&self, ctrl: &ProxyCtrl) {
        if self.open_directions.fetch_sub(1, Ordering::AcqRel) == 1 {
            ctrl.remove_conn(self.id);
        }
    }
}

/// How a reader thread ended, so the writer can pass on the same close to its peer.
enum ReadEnd {
    /// The source sent FIN: forward a half-close and keep the other direction open.
    Eof,
    /// Read error, stop or blackout: close the peer in both directions.
    Abort,
}

fn spawn_direction(
    mut rx: TcpStream,
    mut tx: TcpStream,
    direction: Direction,
    conn: Arc<ConnState>,
    ctrl: Arc<ProxyCtrl>,
) {
    let (q_tx, q_rx) = sync_channel::<(ChunkDecision, Vec<u8>)>(MAX_QUEUED_CHUNKS);
    let read_end = Arc::new(Mutex::new(ReadEnd::Abort));
    let w_ctrl = Arc::clone(&ctrl);
    let w_conn = Arc::clone(&conn);
    let w_end = Arc::clone(&read_end);

    let _ = std::thread::Builder::new()
        .name(format!("horizon-netsim-{}-w", direction.as_str()))
        .spawn(move || {
            let mut clean = true;
            while let Ok((decision, bytes)) = q_rx.recv() {
                if !w_ctrl.wait_until_ns(decision.depart_ns) || tx.write_all(&bytes).is_err() || tx.flush().is_err() {
                    clean = false;
                    break;
                }
                let len = bytes.len() as u64;
                match direction {
                    Direction::Up => w_ctrl.bytes_up.fetch_add(len, Ordering::Relaxed),
                    Direction::Down => w_ctrl.bytes_down.fetch_add(len, Ordering::Relaxed),
                };
                if decision.stalled {
                    match direction {
                        Direction::Up => w_ctrl.stalls_up.fetch_add(1, Ordering::Relaxed),
                        Direction::Down => w_ctrl.stalls_down.fetch_add(1, Ordering::Relaxed),
                    };
                }
                if decision.entered_new_gap {
                    w_ctrl.gaps.fetch_add(1, Ordering::Relaxed);
                }
                w_ctrl.metrics.record_delivered(direction, len, decision);
            }
            let eof = matches!(
                *w_end.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
                ReadEnd::Eof
            );
            let how = if clean && eof && !w_ctrl.is_closed() {
                Shutdown::Write
            } else {
                Shutdown::Both
            };
            let _ = tx.shutdown(how);
            w_conn.finish_direction(&w_ctrl);
        });

    let _ = std::thread::Builder::new()
        .name(format!("horizon-netsim-{}-r", direction.as_str()))
        .spawn(move || {
            let mut shaper = DirectionShaper::new(ctrl.profile, direction, conn.seed, ctrl.gap);
            let mut buf = [0u8; READ_BUF_BYTES];
            while !ctrl.is_closed() {
                match rx.read(&mut buf) {
                    Ok(0) => {
                        *read_end.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = ReadEnd::Eof;
                        break;
                    }
                    Err(_) => break,
                    Ok(n) => {
                        let arrival_ns = ctrl.clock.now_ns();
                        let stalls_on = ctrl.stalls_enabled.load(Ordering::Relaxed);
                        let decision = shaper.schedule_chunk(arrival_ns, n as u64, stalls_on);
                        ctrl.scheduled_chunks.fetch_add(1, Ordering::Release);
                        if q_tx.send((decision, buf[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::ProfileName;
    use std::time::Instant;

    #[test]
    fn clean_proxy_forwards_echo_and_records_stats() {
        let echo_listener = TcpListener::bind("127.0.0.1:0").expect("bind echo");
        let echo_addr = echo_listener.local_addr().expect("echo addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = echo_listener.accept().expect("accept");
            let mut buf = [0u8; 64];
            let n = stream.read(&mut buf).expect("read");
            stream.write_all(&buf[..n]).expect("write");
        });

        let proxy =
            LinkProxy::start(ProxyConfig::for_target(echo_addr, ProfileName::Clean.profile())).expect("start proxy");
        let mut client = TcpStream::connect(proxy.local_addr()).expect("connect");
        client.write_all(b"horizon-netsim-ok").expect("send");
        let mut reply = [0u8; 17];
        client.read_exact(&mut reply).expect("recv");
        assert_eq!(&reply, b"horizon-netsim-ok");

        server.join().expect("server join");
        // The forwarder counts a chunk after `write_all` returns, so the client can read the
        // reply before the down counter moves: wait for both counters with a deadline.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stats = proxy.stats();
        while (stats.bytes_up < 17 || stats.bytes_down < 17) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            stats = proxy.stats();
        }
        assert_eq!(stats.connections, 1);
        assert_eq!(stats.bytes_up, 17);
        assert_eq!(stats.bytes_down, 17);
        assert_eq!(stats.total_stalls(), 0);
        assert_eq!(stats.gaps, 0);
    }

    #[test]
    fn client_half_close_still_delivers_the_server_reply() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind server");
        let server_addr = listener.local_addr().expect("server addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = Vec::new();
            stream.read_to_end(&mut request).expect("read to EOF");
            stream.write_all(b"reply:").expect("write");
            stream.write_all(&request).expect("write");
        });

        let proxy =
            LinkProxy::start(ProxyConfig::for_target(server_addr, ProfileName::Clean.profile())).expect("start proxy");
        let mut client = TcpStream::connect(proxy.local_addr()).expect("connect");
        client.write_all(b"request").expect("send");
        client.shutdown(Shutdown::Write).expect("half-close");
        let mut reply = Vec::new();
        client.read_to_end(&mut reply).expect("read reply");
        assert_eq!(reply, b"reply:request");
        server.join().expect("server join");
    }

    #[test]
    fn single_connection_proxy_accepts_one_client_and_refuses_a_second() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind server");
        let server_addr = listener.local_addr().expect("server addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 4];
            stream.read_exact(&mut buf).expect("read ping");
            stream.write_all(b"pong").expect("write pong");
            // Hold the first connection open until the client closes it.
            let mut drain = [0u8; 4];
            let _ = stream.read(&mut drain);
        });

        let proxy = LinkProxy::start(
            ProxyConfig::for_target(server_addr, ProfileName::Clean.profile()).with_single_connection(),
        )
        .expect("start single-connection proxy");
        let addr = proxy.local_addr();
        assert!(addr.ip().is_loopback());

        let mut first = TcpStream::connect(addr).expect("first client connects");
        first.write_all(b"ping").expect("send ping");
        let mut reply = [0u8; 4];
        first.read_exact(&mut reply).expect("read pong");
        assert_eq!(&reply, b"pong");

        // Once the first connection is served, the listener is already closed.
        let second = TcpStream::connect_timeout(&addr, Duration::from_secs(1));
        assert!(
            second.is_err(),
            "second local client must be refused after single-accept closes the listener"
        );
        assert_eq!(proxy.stats().connections, 1);

        drop(first);
        drop(proxy);
        server.join().expect("server join");
    }
}
