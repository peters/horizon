//! Loopback-only SOCKS5 proxy for away-device local network sharing (`SYNC-98`).
//!
//! Security boundary:
//! - Binds strictly to `127.0.0.1:<port>` (never to a non-loopback address).
//! - Accepts SOCKS5 with "no authentication" (`0x00`) and `CONNECT` (`0x01`) only;
//!   refuses `BIND` and `UDP ASSOCIATE` with reply `0x07`.
//! - Because the loopback listener has no authentication, each local OS user and
//!   each local process of the home computer can use the proxy while a share is
//!   active. On a computer with more than one user, set `sync.network_proxy_port`
//!   to `0` or stop the share (`horizon home network stop`) if that is not
//!   acceptable; a restriction to the home user is a follow-up candidate.
//! - Caps concurrent connections at [`MAX_NETWORK_SHARE_STREAMS`] (`16`),
//!   enforces a 10-second handshake deadline, and closes a locally half-closed
//!   stream after [`HALF_CLOSE_IDLE_TIMEOUT`] (`120 s`) without device data.
//! - Relays bytes opaquely without inspecting or logging payloads.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use horizon_hub::{HubHandle, NetworkStream, NetworkStreamOpenError};
use horizon_sync_protocol::{MAX_NETWORK_SHARE_STREAMS, NetworkStreamOutcome};
use thiserror::Error;

/// Default loopback TCP port for the home SOCKS5 network-share proxy.
pub const DEFAULT_NETWORK_PROXY_PORT: u16 = 8789;
/// Idle timeout for a locally half-closed stream waiting for device-to-home data.
pub const HALF_CLOSE_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

const SOCKS5_VERSION: u8 = 0x05;
const AUTH_NO_AUTH: u8 = 0x00;
const AUTH_NO_ACCEPTABLE: u8 = 0xFF;
const CMD_CONNECT: u8 = 0x01;
const ATYP_IPV4: u8 = 0x01;
const ATYP_DOMAIN: u8 = 0x03;
const ATYP_IPV6: u8 = 0x04;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_POLL_STEP: Duration = Duration::from_millis(200);
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(20);
const RELAY_IDLE_POLL_STEP: Duration = Duration::from_millis(250);
const RELAY_BUFFER_BYTES: usize = 16_384;

/// Runtime status of the home loopback SOCKS5 proxy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetworkProxyStatus {
    Listening(SocketAddr),
    Disabled,
    BindFailed { port: u16, error: String },
}

/// RFC 1928 SOCKS5 reply codes emitted by the home proxy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Socks5Reply {
    Succeeded = 0x00,
    GeneralFailure = 0x01,
    ConnectionNotAllowed = 0x02,
    HostUnreachable = 0x04,
    TtlExpired = 0x06,
    CommandNotSupported = 0x07,
    AddressTypeNotSupported = 0x08,
}

/// Parsed SOCKS5 `CONNECT` destination (IP literal or remote DNS name plus port).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Socks5Target {
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Error)]
pub enum Socks5HandshakeError {
    #[error("io error during SOCKS5 handshake: {0}")]
    Io(#[from] io::Error),
    #[error("unsupported SOCKS version: {0:#04x}")]
    UnsupportedVersion(u8),
    #[error("client did not offer no-authentication method")]
    NoAcceptableAuthMethod,
    #[error("SOCKS5 request refused with reply {0:?}")]
    Reply(Socks5Reply),
}

/// Encode a 10-byte RFC 1928 SOCKS5 reply with `BND.ADDR = 0.0.0.0:0`.
#[must_use]
pub const fn encode_reply(reply: Socks5Reply) -> [u8; 10] {
    [SOCKS5_VERSION, reply as u8, 0x00, ATYP_IPV4, 0, 0, 0, 0, 0, 0]
}

/// Map a hub [`NetworkStreamOpenError`] to its exact RFC 1928 SOCKS5 reply code.
#[must_use]
pub const fn map_open_error(error: &NetworkStreamOpenError) -> Socks5Reply {
    match error {
        NetworkStreamOpenError::NoActiveShare | NetworkStreamOpenError::RefusedScope => {
            Socks5Reply::ConnectionNotAllowed
        }
        NetworkStreamOpenError::InvalidTarget(_)
        | NetworkStreamOpenError::StreamLimit
        | NetworkStreamOpenError::ShareClosed
        | NetworkStreamOpenError::Outcome(NetworkStreamOutcome::Opened) => Socks5Reply::GeneralFailure,
        NetworkStreamOpenError::Outcome(outcome) => map_stream_outcome(*outcome),
    }
}

/// Map a protocol [`NetworkStreamOutcome`] to its exact RFC 1928 SOCKS5 reply code.
#[must_use]
pub const fn map_stream_outcome(outcome: NetworkStreamOutcome) -> Socks5Reply {
    match outcome {
        NetworkStreamOutcome::Opened => Socks5Reply::Succeeded,
        NetworkStreamOutcome::RefusedScope => Socks5Reply::ConnectionNotAllowed,
        NetworkStreamOutcome::Unreachable => Socks5Reply::HostUnreachable,
        NetworkStreamOutcome::Timeout => Socks5Reply::TtlExpired,
        NetworkStreamOutcome::Limit | NetworkStreamOutcome::Failed | NetworkStreamOutcome::Unspecified => {
            Socks5Reply::GeneralFailure
        }
    }
}

/// Parse a SOCKS5 greeting and verify that `0x00` (no authentication) is offered.
///
/// # Errors
/// Returns [`Socks5HandshakeError`] on I/O error, wrong protocol version, or missing `0x00` method.
pub fn parse_greeting(reader: &mut impl Read) -> Result<(), Socks5HandshakeError> {
    let mut header = [0u8; 2];
    reader.read_exact(&mut header)?;
    if header[0] != SOCKS5_VERSION {
        return Err(Socks5HandshakeError::UnsupportedVersion(header[0]));
    }
    let count = usize::from(header[1]);
    if count == 0 {
        return Err(Socks5HandshakeError::NoAcceptableAuthMethod);
    }
    let mut methods = [0u8; 255];
    reader.read_exact(&mut methods[..count])?;
    if methods[..count].contains(&AUTH_NO_AUTH) {
        Ok(())
    } else {
        Err(Socks5HandshakeError::NoAcceptableAuthMethod)
    }
}

/// Parse a SOCKS5 `CONNECT` request for IPv4, IPv6, or domain name targets.
///
/// # Errors
/// Returns [`Socks5HandshakeError`] on I/O error, wrong version, unsupported command (`0x07`),
/// unsupported address type (`0x08`), or malformed reserved/domain bytes (`0x01`).
pub fn parse_connect_request(reader: &mut impl Read) -> Result<Socks5Target, Socks5HandshakeError> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header)?;
    if header[0] != SOCKS5_VERSION {
        return Err(Socks5HandshakeError::UnsupportedVersion(header[0]));
    }
    if header[2] != 0x00 {
        return Err(Socks5HandshakeError::Reply(Socks5Reply::GeneralFailure));
    }
    if header[1] != CMD_CONNECT {
        return Err(Socks5HandshakeError::Reply(Socks5Reply::CommandNotSupported));
    }

    let host = match header[3] {
        ATYP_IPV4 => {
            let mut octets = [0u8; 4];
            reader.read_exact(&mut octets)?;
            Ipv4Addr::from(octets).to_string()
        }
        ATYP_IPV6 => {
            let mut octets = [0u8; 16];
            reader.read_exact(&mut octets)?;
            Ipv6Addr::from(octets).to_string()
        }
        ATYP_DOMAIN => {
            let mut len_buf = [0u8; 1];
            reader.read_exact(&mut len_buf)?;
            let len = usize::from(len_buf[0]);
            if len == 0 {
                return Err(Socks5HandshakeError::Reply(Socks5Reply::GeneralFailure));
            }
            let mut name_buf = [0u8; 255];
            reader.read_exact(&mut name_buf[..len])?;
            let host = std::str::from_utf8(&name_buf[..len])
                .map_err(|_| Socks5HandshakeError::Reply(Socks5Reply::GeneralFailure))?;
            host.to_owned()
        }
        _ => return Err(Socks5HandshakeError::Reply(Socks5Reply::AddressTypeNotSupported)),
    };

    let mut port_buf = [0u8; 2];
    reader.read_exact(&mut port_buf)?;
    let port = u16::from_be_bytes(port_buf);
    Ok(Socks5Target { host, port })
}

/// Running or inactive loopback SOCKS5 proxy owned by [`super::SyncHomeService`].
pub struct NetworkProxy {
    status: NetworkProxyStatus,
    shutdown: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl NetworkProxy {
    /// Start the loopback-only SOCKS5 proxy if `port` is `Some`.
    ///
    /// When `port` is `None`, the proxy stays disabled. When binding fails (for example,
    /// the port is already in use), the error is logged and recorded in [`NetworkProxyStatus::BindFailed`]
    /// so the home continues starting.
    #[must_use]
    pub fn start(port: Option<u16>, hub: Arc<HubHandle>) -> Self {
        Self::start_with_half_close_idle_timeout(port, hub, HALF_CLOSE_IDLE_TIMEOUT)
    }

    /// Start the loopback-only SOCKS5 proxy with a custom half-close idle timeout (used by tests).
    #[must_use]
    pub fn start_with_half_close_idle_timeout(
        port: Option<u16>,
        hub: Arc<HubHandle>,
        half_close_idle_timeout: Duration,
    ) -> Self {
        let Some(port) = port else {
            return Self::inactive(NetworkProxyStatus::Disabled);
        };
        let requested = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let listener = match TcpListener::bind(requested) {
            Ok(listener) => listener,
            Err(error) => {
                tracing::warn!(
                    port,
                    %error,
                    "could not bind home network-share SOCKS5 proxy on 127.0.0.1; home will continue without proxy"
                );
                return Self::inactive(NetworkProxyStatus::BindFailed {
                    port,
                    error: error.to_string(),
                });
            }
        };
        let bound_addr = match listener.local_addr() {
            Ok(addr) => addr,
            Err(error) => {
                tracing::warn!(
                    port,
                    %error,
                    "could not read bound address of home network-share SOCKS5 proxy"
                );
                return Self::inactive(NetworkProxyStatus::BindFailed {
                    port,
                    error: error.to_string(),
                });
            }
        };
        if let Err(error) = listener.set_nonblocking(true) {
            tracing::warn!(
                addr = %bound_addr,
                %error,
                "could not configure home network-share SOCKS5 listener"
            );
            return Self::inactive(NetworkProxyStatus::BindFailed {
                port: bound_addr.port(),
                error: error.to_string(),
            });
        }

        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_worker = Arc::clone(&shutdown);
        let active = Arc::new(AtomicUsize::new(0));
        match std::thread::Builder::new()
            .name("horizon-net-proxy".into())
            .spawn(move || accept_loop(&listener, &hub, &shutdown_worker, &active, half_close_idle_timeout))
        {
            Ok(worker) => {
                tracing::info!(addr = %bound_addr, "home network-share SOCKS5 proxy listening");
                Self {
                    status: NetworkProxyStatus::Listening(bound_addr),
                    shutdown,
                    worker: Some(worker),
                }
            }
            Err(error) => {
                tracing::warn!(
                    addr = %bound_addr,
                    %error,
                    "could not spawn home network-share SOCKS5 proxy thread"
                );
                Self::inactive(NetworkProxyStatus::BindFailed {
                    port: bound_addr.port(),
                    error: error.to_string(),
                })
            }
        }
    }

    fn inactive(status: NetworkProxyStatus) -> Self {
        Self {
            status,
            shutdown: Arc::new(AtomicBool::new(true)),
            worker: None,
        }
    }

    #[must_use]
    pub fn status(&self) -> NetworkProxyStatus {
        self.status.clone()
    }

    pub fn stop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for NetworkProxy {
    fn drop(&mut self) {
        self.stop();
    }
}

struct ActiveConnectionGuard {
    active: Arc<AtomicUsize>,
}

impl Drop for ActiveConnectionGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire_connection_slot(active: &Arc<AtomicUsize>) -> Option<ActiveConnectionGuard> {
    let mut current = active.load(Ordering::Acquire);
    while current < MAX_NETWORK_SHARE_STREAMS {
        match active.compare_exchange_weak(current, current + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {
                return Some(ActiveConnectionGuard {
                    active: Arc::clone(active),
                });
            }
            Err(observed) => current = observed,
        }
    }
    None
}

fn accept_loop(
    listener: &TcpListener,
    hub: &Arc<HubHandle>,
    shutdown: &Arc<AtomicBool>,
    active: &Arc<AtomicUsize>,
    half_close_idle_timeout: Duration,
) {
    while !shutdown.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                let Some(guard) = try_acquire_connection_slot(active) else {
                    tracing::debug!(
                        limit = MAX_NETWORK_SHARE_STREAMS,
                        "refusing home SOCKS5 connection above concurrent stream limit"
                    );
                    drop(stream);
                    continue;
                };
                let hub_conn = Arc::clone(hub);
                let shutdown_conn = Arc::clone(shutdown);
                if let Err(error) = std::thread::Builder::new()
                    .name("horizon-net-proxy-conn".into())
                    .spawn(move || {
                        let _guard = guard;
                        handle_connection(stream, &hub_conn, &shutdown_conn, half_close_idle_timeout);
                    })
                {
                    tracing::debug!(%error, "could not spawn home SOCKS5 connection thread");
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(ACCEPT_POLL_INTERVAL);
            }
            Err(error) => {
                tracing::debug!(%error, "home SOCKS5 accept error");
                std::thread::sleep(ACCEPT_POLL_INTERVAL);
            }
        }
    }
}

struct DeadlineReader<'a> {
    stream: &'a mut TcpStream,
    deadline: Instant,
    shutdown: &'a AtomicBool,
}

impl Read for DeadlineReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.shutdown.load(Ordering::Acquire) {
                return Err(io::Error::new(ErrorKind::ConnectionAborted, "proxy shutting down"));
            }
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(ErrorKind::TimedOut, "SOCKS5 handshake timed out"));
            }
            let step = remaining.min(HANDSHAKE_POLL_STEP);
            self.stream.set_read_timeout(Some(step))?;
            match self.stream.read(buf) {
                Ok(n) => return Ok(n),
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                Err(error) => return Err(error),
            }
        }
    }
}

fn handle_connection(mut stream: TcpStream, hub: &HubHandle, shutdown: &AtomicBool, half_close_idle_timeout: Duration) {
    // On BSD/macOS, accepted sockets inherit O_NONBLOCK from the listener;
    // switch to blocking mode so read/write timeouts and relay I/O behave consistently.
    if let Err(error) = stream.set_nonblocking(false) {
        tracing::debug!(%error, "could not set accepted SOCKS5 socket to blocking mode");
        return;
    }
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;

    let greeting_result = {
        let mut reader = DeadlineReader {
            stream: &mut stream,
            deadline,
            shutdown,
        };
        parse_greeting(&mut reader)
    };
    match greeting_result {
        Ok(()) => {
            if stream.write_all(&[SOCKS5_VERSION, AUTH_NO_AUTH]).is_err() {
                return;
            }
        }
        Err(Socks5HandshakeError::NoAcceptableAuthMethod) => {
            let _ = stream.write_all(&[SOCKS5_VERSION, AUTH_NO_ACCEPTABLE]);
            return;
        }
        Err(_) => return,
    }

    let target = {
        let mut reader = DeadlineReader {
            stream: &mut stream,
            deadline,
            shutdown,
        };
        match parse_connect_request(&mut reader) {
            Ok(target) => target,
            Err(Socks5HandshakeError::Reply(reply)) => {
                let _ = stream.write_all(&encode_reply(reply));
                return;
            }
            Err(_) => return,
        }
    };

    let net_stream = match hub.open_network_stream(&target.host, target.port) {
        Ok(net_stream) => net_stream,
        Err(error) => {
            let reply = map_open_error(&error);
            let _ = stream.write_all(&encode_reply(reply));
            return;
        }
    };

    if stream.write_all(&encode_reply(Socks5Reply::Succeeded)).is_err() {
        net_stream.close();
        return;
    }

    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(None);
    relay_bidirectional(stream, net_stream, half_close_idle_timeout);
}

fn relay_bidirectional(mut tcp_read: TcpStream, mut net_read: NetworkStream, half_close_idle_timeout: Duration) {
    let Ok(mut tcp_write) = tcp_read.try_clone() else {
        net_read.close();
        let _ = tcp_read.shutdown(Shutdown::Both);
        return;
    };
    let mut net_write = net_read.try_clone();
    let local_half_closed = AtomicBool::new(false);
    let local_half_closed_ref = &local_half_closed;

    std::thread::scope(|scope| {
        let local_to_device = scope.spawn(move || {
            let mut buf = [0u8; RELAY_BUFFER_BYTES];
            let mut local_eof = false;
            loop {
                match tcp_read.read(&mut buf) {
                    Ok(0) => {
                        local_eof = true;
                        break;
                    }
                    Ok(n) => {
                        if net_write.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            if local_eof {
                net_write.shutdown_write();
                let _ = tcp_read.shutdown(Shutdown::Read);
                local_half_closed_ref.store(true, Ordering::Release);
            } else {
                net_write.close();
                let _ = tcp_read.shutdown(Shutdown::Both);
            }
        });

        let poll_step = (half_close_idle_timeout / 4)
            .min(RELAY_IDLE_POLL_STEP)
            .max(Duration::from_millis(1));
        net_read.set_read_timeout(Some(poll_step));
        let mut idle_since: Option<Instant> = None;
        let mut buf = [0u8; RELAY_BUFFER_BYTES];
        loop {
            match net_read.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    idle_since = None;
                    if tcp_write.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                    if local_half_closed.load(Ordering::Acquire) {
                        let since = *idle_since.get_or_insert_with(Instant::now);
                        if since.elapsed() >= half_close_idle_timeout {
                            tracing::debug!(
                                timeout_ms = half_close_idle_timeout.as_millis(),
                                "closing half-closed home SOCKS5 stream after idle timeout"
                            );
                            break;
                        }
                    } else {
                        idle_since = None;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = tcp_write.shutdown(Shutdown::Both);
        net_read.close();
        let _ = local_to_device.join();
    });
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use horizon_hub::NetworkStreamOpenError;
    use horizon_sync_protocol::{NetworkStreamOutcome, ProtocolValidationError};

    use super::{
        Socks5HandshakeError, Socks5Reply, Socks5Target, encode_reply, map_open_error, map_stream_outcome,
        parse_connect_request, parse_greeting,
    };

    #[test]
    fn sync_network_proxy_parses_greeting_methods() {
        let mut ok_single = Cursor::new([0x05, 0x01, 0x00]);
        assert!(parse_greeting(&mut ok_single).is_ok());

        let mut ok_multi = Cursor::new([0x05, 0x03, 0x02, 0x01, 0x00]);
        assert!(parse_greeting(&mut ok_multi).is_ok());

        let mut no_noauth = Cursor::new([0x05, 0x02, 0x01, 0x02]);
        assert!(matches!(
            parse_greeting(&mut no_noauth),
            Err(Socks5HandshakeError::NoAcceptableAuthMethod)
        ));

        let mut zero_methods = Cursor::new([0x05, 0x00]);
        assert!(matches!(
            parse_greeting(&mut zero_methods),
            Err(Socks5HandshakeError::NoAcceptableAuthMethod)
        ));

        let mut wrong_ver = Cursor::new([0x04, 0x01, 0x00]);
        assert!(matches!(
            parse_greeting(&mut wrong_ver),
            Err(Socks5HandshakeError::UnsupportedVersion(0x04))
        ));
    }

    #[test]
    fn sync_network_proxy_parses_connect_targets_and_refuses_other_commands() {
        let mut ipv4 = Cursor::new([0x05, 0x01, 0x00, 0x01, 192, 168, 10, 20, 0x00, 0x50]);
        assert_eq!(
            parse_connect_request(&mut ipv4).expect("ipv4"),
            Socks5Target {
                host: "192.168.10.20".into(),
                port: 80,
            }
        );

        let mut domain = Cursor::new([
            0x05, 0x01, 0x00, 0x03, 8, b'e', b'c', b'h', b'o', b'.', b'l', b'a', b'n', 0x1F, 0x90,
        ]);
        assert_eq!(
            parse_connect_request(&mut domain).expect("domain"),
            Socks5Target {
                host: "echo.lan".into(),
                port: 8080,
            }
        );

        let mut ipv6 = Cursor::new([
            0x05, 0x01, 0x00, 0x04, 0xfd, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0x01, 0xBB,
        ]);
        assert_eq!(
            parse_connect_request(&mut ipv6).expect("ipv6"),
            Socks5Target {
                host: "fd00::1".into(),
                port: 443,
            }
        );

        let mut bind_cmd = Cursor::new([0x05, 0x02, 0x00, 0x01, 0, 0, 0, 0, 0, 0]);
        assert!(matches!(
            parse_connect_request(&mut bind_cmd),
            Err(Socks5HandshakeError::Reply(Socks5Reply::CommandNotSupported))
        ));

        let mut udp_cmd = Cursor::new([0x05, 0x03, 0x00, 0x01, 0, 0, 0, 0, 0, 0]);
        assert!(matches!(
            parse_connect_request(&mut udp_cmd),
            Err(Socks5HandshakeError::Reply(Socks5Reply::CommandNotSupported))
        ));

        let mut bad_atyp = Cursor::new([0x05, 0x01, 0x00, 0x09]);
        assert!(matches!(
            parse_connect_request(&mut bad_atyp),
            Err(Socks5HandshakeError::Reply(Socks5Reply::AddressTypeNotSupported))
        ));

        let mut bad_rsv = Cursor::new([0x05, 0x01, 0x01, 0x01]);
        assert!(matches!(
            parse_connect_request(&mut bad_rsv),
            Err(Socks5HandshakeError::Reply(Socks5Reply::GeneralFailure))
        ));

        let mut empty_domain = Cursor::new([0x05, 0x01, 0x00, 0x03, 0x00, 0x00, 0x50]);
        assert!(matches!(
            parse_connect_request(&mut empty_domain),
            Err(Socks5HandshakeError::Reply(Socks5Reply::GeneralFailure))
        ));

        let mut bad_utf8_domain = Cursor::new([0x05, 0x01, 0x00, 0x03, 0x02, 0xFF, 0xFE, 0x00, 0x50]);
        assert!(matches!(
            parse_connect_request(&mut bad_utf8_domain),
            Err(Socks5HandshakeError::Reply(Socks5Reply::GeneralFailure))
        ));
    }

    #[test]
    fn sync_network_proxy_maps_every_open_error_and_outcome_to_exact_reply() {
        assert_eq!(
            encode_reply(Socks5Reply::Succeeded),
            [0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            encode_reply(Socks5Reply::ConnectionNotAllowed),
            [0x05, 0x02, 0x00, 0x01, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            encode_reply(Socks5Reply::CommandNotSupported),
            [0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0]
        );

        assert_eq!(
            map_open_error(&NetworkStreamOpenError::NoActiveShare),
            Socks5Reply::ConnectionNotAllowed
        );
        assert_eq!(
            map_open_error(&NetworkStreamOpenError::RefusedScope),
            Socks5Reply::ConnectionNotAllowed
        );
        assert_eq!(
            map_open_error(&NetworkStreamOpenError::InvalidTarget(
                ProtocolValidationError::InvalidPayload("port")
            )),
            Socks5Reply::GeneralFailure
        );
        assert_eq!(
            map_open_error(&NetworkStreamOpenError::StreamLimit),
            Socks5Reply::GeneralFailure
        );
        assert_eq!(
            map_open_error(&NetworkStreamOpenError::ShareClosed),
            Socks5Reply::GeneralFailure
        );
        assert_eq!(
            map_open_error(&NetworkStreamOpenError::Outcome(NetworkStreamOutcome::Opened)),
            Socks5Reply::GeneralFailure
        );
        assert_eq!(
            map_open_error(&NetworkStreamOpenError::Outcome(NetworkStreamOutcome::RefusedScope)),
            Socks5Reply::ConnectionNotAllowed
        );
        assert_eq!(
            map_open_error(&NetworkStreamOpenError::Outcome(NetworkStreamOutcome::Unreachable)),
            Socks5Reply::HostUnreachable
        );
        assert_eq!(
            map_open_error(&NetworkStreamOpenError::Outcome(NetworkStreamOutcome::Timeout)),
            Socks5Reply::TtlExpired
        );
        assert_eq!(
            map_open_error(&NetworkStreamOpenError::Outcome(NetworkStreamOutcome::Limit)),
            Socks5Reply::GeneralFailure
        );
        assert_eq!(
            map_open_error(&NetworkStreamOpenError::Outcome(NetworkStreamOutcome::Failed)),
            Socks5Reply::GeneralFailure
        );
        assert_eq!(
            map_open_error(&NetworkStreamOpenError::Outcome(NetworkStreamOutcome::Unspecified)),
            Socks5Reply::GeneralFailure
        );

        assert_eq!(map_stream_outcome(NetworkStreamOutcome::Opened), Socks5Reply::Succeeded);
        assert_eq!(
            map_stream_outcome(NetworkStreamOutcome::RefusedScope),
            Socks5Reply::ConnectionNotAllowed
        );
        assert_eq!(
            map_stream_outcome(NetworkStreamOutcome::Unreachable),
            Socks5Reply::HostUnreachable
        );
        assert_eq!(
            map_stream_outcome(NetworkStreamOutcome::Timeout),
            Socks5Reply::TtlExpired
        );
        assert_eq!(
            map_stream_outcome(NetworkStreamOutcome::Limit),
            Socks5Reply::GeneralFailure
        );
        assert_eq!(
            map_stream_outcome(NetworkStreamOutcome::Failed),
            Socks5Reply::GeneralFailure
        );
        assert_eq!(
            map_stream_outcome(NetworkStreamOutcome::Unspecified),
            Socks5Reply::GeneralFailure
        );
    }
}
