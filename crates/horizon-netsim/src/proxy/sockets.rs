//! Sockets that give the sender the back pressure of the link.
//!
//! On loopback the kernel offers segments of 64 KiB and buffers of megabytes. A sender
//! would fill them at once, and its window would open again only in large steps.

use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::time::Duration;

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use crate::profile::{Direction, NetworkProfile};

/// Requested size of each socket buffer on a link with a rate. The window of the sender
/// opens in steps of about this size. Linux doubles the value.
const RATED_BUFFER_BYTES: usize = 4 * 1024;
/// The same on a link without a rate, where a smaller buffer would limit the throughput.
const UNRATED_BUFFER_BYTES: usize = 64 * 1024;
/// Segment size of a usual path. It also keeps the send buffer of the sender small.
const SEGMENT_BYTES: u32 = 1_448;
/// macOS adds up to 32 segments to a receive buffer, also to one with a fixed size.
const KERNEL_ADDS_SEGMENTS: bool = cfg!(target_vendor = "apple");
/// Receive buffer on a link with a rate where the kernel adds segments.
///
/// It must hold two loopback segments of 16 KiB. With less, the peer never sees room for
/// one segment, and it sends only when its persist timer ends.
const RATED_RECEIVE_BYTES_WITH_ADDED_SEGMENTS: usize = 32 * 1024;
const LISTEN_BACKLOG: i32 = 128;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn listen(addr: &str, profile: NetworkProfile) -> io::Result<TcpListener> {
    let mut last_error = io::Error::new(io::ErrorKind::AddrNotAvailable, "no socket address resolved");
    for addr in addr.to_socket_addrs()? {
        match listen_on(addr, profile) {
            Ok(listener) => return Ok(listener),
            Err(err) => last_error = err,
        }
    }
    Err(last_error)
}

fn listen_on(addr: SocketAddr, profile: NetworkProfile) -> io::Result<TcpListener> {
    let socket = link_socket(addr, profile)?;
    // As the standard library does: a new proxy can use the address of an old one.
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.bind(&SockAddr::from(addr))?;
    socket.listen(LISTEN_BACKLOG)?;
    Ok(socket.into())
}

pub(super) fn connect(target: SocketAddr, profile: NetworkProfile) -> io::Result<TcpStream> {
    let socket = link_socket(target, profile)?;
    socket.connect_timeout(&SockAddr::from(target), CONNECT_TIMEOUT)?;
    size_buffers(&socket, profile)?;
    Ok(socket.into())
}

/// Sizes the buffers of an open socket for the profile, also after a change of it.
pub(super) fn size_buffers(socket: &Socket, profile: NetworkProfile) -> io::Result<()> {
    let (receive, send) = match (has_rate(profile), KERNEL_ADDS_SEGMENTS) {
        (false, _) => (UNRATED_BUFFER_BYTES, UNRATED_BUFFER_BYTES),
        (true, false) => (RATED_BUFFER_BYTES, RATED_BUFFER_BYTES),
        (true, true) => {
            // Smaller segments make the added part smaller. macOS accepts the size only on
            // an open socket, so a refusal before that is expected.
            #[cfg(unix)]
            let _ = socket.set_tcp_mss(SEGMENT_BYTES);
            (RATED_RECEIVE_BYTES_WITH_ADDED_SEGMENTS, RATED_BUFFER_BYTES)
        }
    };
    socket.set_recv_buffer_size(receive)?;
    socket.set_send_buffer_size(send)
}

fn has_rate(profile: NetworkProfile) -> bool {
    [Direction::Up, Direction::Down]
        .into_iter()
        .any(|direction| profile.rate_kbit(direction).is_some())
}

/// The sizes must be set before `listen` and `connect`: the first packet announces them.
fn link_socket(addr: SocketAddr, profile: NetworkProfile) -> io::Result<Socket> {
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    size_buffers(&socket, profile)?;
    // Not each system permits this before the connection. Its send buffer is then larger.
    #[cfg(unix)]
    let _ = socket.set_tcp_mss(SEGMENT_BYTES);
    Ok(socket)
}
