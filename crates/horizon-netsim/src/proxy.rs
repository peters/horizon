//! Userspace TCP link simulator proxy.
//!
//! Forwards opaque TCP byte streams between a local listener and a target address,
//! applying a [`NetworkProfile`] per direction without requiring root privileges.

mod connection;
mod lane;
mod link;
mod sockets;

use std::fmt;
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::NetSimError;
use crate::model::{LinkMeasurements, LinkMetrics};
use crate::profile::{GapSchedule, NetworkProfile};
use link::Link;

/// Default loopback listen address for the CLI binary.
pub const DEFAULT_LISTEN_ADDR: &str = "127.0.0.1:18787";
/// Default deterministic PRNG seed.
pub const DEFAULT_SEED: u64 = 1;
/// Maximum number of concurrent proxied TCP connections.
pub const DEFAULT_MAX_CONNECTIONS: usize = 128;

const ACCEPT_RETRY_PAUSE: Duration = Duration::from_millis(10);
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
    /// Seed for the deterministic jitter and loss of all connections.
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
    /// - When recorded: when the upstream connect succeeds, after the simulated connection setup.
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
    /// Segments that arrived after a simulated random loss, client -> target.
    ///
    /// - Basis: traffic.
    /// - Unit: delivered segments that the sender sent again because of the loss.
    /// - When recorded: at delivery time, after destination `write_all` + `flush` succeed.
    pub stalls_up: u64,
    /// Segments that arrived after a simulated random loss, target -> client.
    ///
    /// - Basis: traffic.
    /// - Unit: delivered segments that the sender sent again because of the loss.
    /// - When recorded: at delivery time, after destination `write_all` + `flush` succeed.
    pub stalls_down: u64,
    /// Periodic gap windows encountered by delivered traffic on this proxy.
    ///
    /// - Basis: traffic.
    /// - Unit: gap windows for each direction of each connection that took a delivered segment.
    /// - When recorded: at delivery time, after destination `write_all` + `flush` succeed.
    pub gaps: u64,
}

impl LinkStats {
    /// Total forwarded bytes across both directions.
    #[must_use]
    pub const fn total_bytes(self) -> u64 {
        self.bytes_up.saturating_add(self.bytes_down)
    }

    /// Segments that arrived after a simulated random loss, across both directions.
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

/// Connections that the proxy holds now, reported by [`LinkProxy::connection_counts`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConnectionCounts {
    /// Connections that the link serves, also while it is frozen.
    pub live: usize,
    /// Silent connections that a [`LinkProxy::strand`] left open.
    pub stranded: usize,
}

/// Running userspace TCP link simulator proxy.
///
/// Dropping the handle stops the listener and severs active proxy connections.
pub struct LinkProxy {
    addr: SocketAddr,
    link: Arc<Link>,
    listener_closed: Arc<AtomicBool>,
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

        let listener =
            sockets::listen(&config.listen_addr, config.profile).map_err(|source| NetSimError::BindListener {
                addr: config.listen_addr.clone(),
                source,
            })?;
        let addr = listener.local_addr().map_err(NetSimError::LocalAddr)?;
        let link = Arc::new(Link::new(&config)?);
        let listener_closed = Arc::new(AtomicBool::new(false));

        let accept_link = Arc::clone(&link);
        let closed = Arc::clone(&listener_closed);
        std::thread::Builder::new()
            .name("horizon-netsim-accept".to_owned())
            .spawn(move || {
                accept_loop(listener, target_addr, config.single_connection, &accept_link);
                closed.store(true, Ordering::Release);
            })
            .map_err(|source| NetSimError::BindListener {
                addr: config.listen_addr,
                source,
            })?;

        Ok(Self {
            addr,
            link,
            listener_closed,
        })
    }

    /// Returns the actual bound local socket address.
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns a snapshot of cumulative traffic, stall, and gap counters.
    #[must_use]
    pub fn stats(&self) -> LinkStats {
        self.link.stats()
    }

    /// Returns how many connections are live and how many are stranded now.
    #[must_use]
    pub fn connection_counts(&self) -> ConnectionCounts {
        self.link.connection_counts()
    }

    /// Returns a snapshot of detailed per-direction measurements and delay percentiles.
    #[must_use]
    pub fn measurements(&self) -> LinkMeasurements {
        self.link.metrics.snapshot()
    }

    /// Returns a shared handle to this proxy's metrics collector.
    #[must_use]
    pub fn metrics(&self) -> Arc<LinkMetrics> {
        self.link.metrics.collector()
    }

    /// Returns the number of blocks read from the sockets and queued for scheduled delivery (for deterministic test synchronization).
    #[must_use]
    pub fn scheduled_chunks(&self) -> u64 {
        self.link.scheduled_chunks()
    }

    /// Returns the number of bytes in the blocks of [`Self::scheduled_chunks`].
    #[must_use]
    pub fn scheduled_bytes(&self) -> u64 {
        self.link.scheduled_bytes()
    }

    /// Loses every packet in both directions. No connection closes, and a new one waits.
    ///
    /// The metrics count no blackout for a freeze: only its owner knows that the link is dead.
    pub fn freeze(&self) {
        self.link.set_frozen(true);
    }

    /// Ends a [`Self::freeze`]. The held bytes leave in order when their sender tries again, up to
    /// one retransmission timeout after this call. The timeout doubles with each try.
    pub fn unfreeze(&self) {
        self.link.set_frozen(false);
    }

    /// Returns whether a [`Self::freeze`] holds the link now.
    #[must_use]
    pub fn is_frozen(&self) -> bool {
        self.link.conditions().frozen
    }

    /// Makes the present connections silent for ever, as after a change of the network path.
    ///
    /// Neither side sees a close, and new connections work. The sockets stay open until the
    /// proxy stops.
    pub fn strand(&self) {
        self.link.strand_all();
    }

    /// Changes the profile and its gap schedule for the packets that leave from now on.
    pub fn set_profile(&self, profile: NetworkProfile) {
        self.link.set_profile(profile);
    }

    /// Enables or disables a manual full blackout (severs active sockets and refuses new ones).
    pub fn set_blackout(&self, down: bool) {
        self.link.set_blackout(down);
    }

    /// Closes the connections that are not stranded, without keeping blackout enabled.
    pub fn sever_once(&self) {
        self.link.sever_all();
    }

    /// Enables or disables the random loss of the profile at runtime.
    pub fn set_stalls_enabled(&self, enabled: bool) {
        self.link.set_stalls_enabled(enabled);
    }

    /// Stops the proxy listener and severs all connections, also the stranded ones.
    pub fn shutdown(&self) {
        if !self.link.stop() {
            return;
        }
        self.link.metrics.detach();
        if !self.listener_closed.load(Ordering::Acquire) {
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

fn accept_loop(listener: TcpListener, target: SocketAddr, single_connection: bool, link: &Arc<Link>) {
    loop {
        let accepted = listener.accept();
        if link.is_stopped() {
            return;
        }
        let Ok((client, _)) = accepted else {
            // A lasting failure, such as no free file descriptor, must not spin the loop.
            std::thread::sleep(ACCEPT_RETRY_PAUSE);
            continue;
        };
        if single_connection {
            // Stop listening immediately so no second local process can connect.
            drop(listener);
            connection::start(link, client, target);
            return;
        }
        connection::start(link, client, target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::ProfileName;
    use std::io::{Read, Write};
    use std::net::Shutdown;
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
